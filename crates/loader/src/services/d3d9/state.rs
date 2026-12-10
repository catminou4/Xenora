// SPDX-License-Identifier: GPL-3.0-or-later
//! Direct3D 9 pipeline bindings, state words and selective state blocks.

use super::*;
use xenora_d3d9::ffp::{
    self, FfpState, Fog, Light, LightKind, Material, Matrix, Stage, TextureArg, TextureOp,
};
use xenora_d3d9::interp::{Constants, Vec4};
use xenora_d3d9::raster::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct Stream {
    pub buffer: Option<u64>,
    pub offset: usize,
    pub stride: usize,
    pub frequency: u32,
}
impl Default for Stream {
    fn default() -> Self {
        Self {
            buffer: None,
            offset: 0,
            stride: 0,
            frequency: 1,
        }
    }
}

#[derive(Clone)]
pub(super) struct Pipeline {
    pub fvf: u32,
    pub declaration: Option<u64>,
    pub vertex: Option<u64>,
    pub pixel: Option<u64>,
    pub vs_constants: Constants,
    pub ps_constants: Constants,
    pub streams: [Stream; 8],
    pub indices: Option<u64>,
    pub textures: [Option<u64>; 20],
    render: BTreeMap<u32, u32>,
    stages: [[u32; 12]; 4],
    samplers: [[u32; 8]; 20],
    transforms: [Matrix; 3],
    material: [u8; 68],
    lights: [Option<[u8; 104]>; 8],
    enabled: [bool; 8],
    pub viewport: Viewport,
    scissor: Rect,
}

const RENDER_DEFAULTS: &[(u32, u32)] = &[
    (7, 0),
    (8, 3),
    (9, 2),
    (14, 1),
    (15, 0),
    (19, 2),
    (20, 1),
    (22, 3),
    (23, 4),
    (24, 0),
    (25, 8),
    (27, 0),
    (28, 0),
    (29, 0),
    (34, 0),
    (35, 0),
    (36, 0),
    (37, 1.0f32.to_bits()),
    (38, 1.0f32.to_bits()),
    (52, 0),
    (53, 1),
    (54, 1),
    (55, 1),
    (56, 8),
    (57, 0),
    (58, u32::MAX),
    (59, u32::MAX),
    (60, u32::MAX),
    (136, 1),
    (137, 1),
    (139, 0),
    (140, 0),
    (141, 1),
    (142, 1),
    (143, 0),
    (145, 1),
    (146, 2),
    (147, 0),
    (148, 0),
    (168, 15),
    (171, 1),
    (174, 0),
    (175, 0),
    (185, 0),
    (186, 1),
    (187, 1),
    (188, 1),
    (189, 8),
    (190, 15),
    (191, 15),
    (192, 15),
    (193, u32::MAX),
    (195, 0),
    (206, 0),
    (207, 2),
    (208, 1),
    (209, 1),
];

impl Pipeline {
    pub(super) fn new(width: u32, height: u32, depth: bool) -> Self {
        let mut render: BTreeMap<_, _> = RENDER_DEFAULTS.iter().copied().collect();
        render.insert(7, u32::from(depth));
        let mut stages = [[0; 12]; 4];
        for (i, s) in stages.iter_mut().enumerate() {
            s[1] = if i == 0 { 4 } else { 1 };
            s[2] = 2;
            s[3] = 1;
            s[4] = if i == 0 { 2 } else { 1 };
            s[5] = 2;
            s[6] = 1;
            s[11] = i as u32;
        }
        let mut material = [0; 68];
        for field in material[..32].as_chunks_mut::<4>().0.iter_mut() {
            field.copy_from_slice(&1.0f32.to_le_bytes());
        }
        Self {
            fvf: 0,
            declaration: None,
            vertex: None,
            pixel: None,
            vs_constants: Constants::default(),
            ps_constants: Constants::default(),
            streams: [Stream::default(); 8],
            indices: None,
            textures: [None; 20],
            render,
            stages,
            samplers: [[0, 1, 1, 1, 0, 1, 1, 0]; 20],
            transforms: [ffp::IDENTITY; 3],
            material,
            lights: [None; 8],
            enabled: [false; 8],
            viewport: Viewport {
                x: 0,
                y: 0,
                width,
                height,
                min_depth: 0.,
                max_depth: 1.,
            },
            scissor: Rect {
                left: 0,
                top: 0,
                right: width,
                bottom: height,
            },
        }
    }
    pub(super) fn references(&self) -> Vec<u64> {
        let mut result = Vec::new();
        result.extend(self.declaration);
        result.extend(self.vertex);
        result.extend(self.pixel);
        result.extend(self.indices);
        result.extend(self.streams.iter().filter_map(|s| s.buffer));
        result.extend(self.textures.iter().flatten().copied());
        result
    }
    fn rs(&self, id: u32) -> u32 {
        self.render[&id]
    }

    pub(super) fn raster(&self, has_depth: bool) -> Hr<RasterState> {
        let stencil = if self.rs(52) != 0 {
            let front = StencilFace {
                func: compare(self.rs(56))?,
                fail: stencil_op(self.rs(53))?,
                depth_fail: stencil_op(self.rs(54))?,
                pass: stencil_op(self.rs(55))?,
            };
            let back = if self.rs(185) != 0 {
                StencilFace {
                    func: compare(self.rs(189))?,
                    fail: stencil_op(self.rs(186))?,
                    depth_fail: stencil_op(self.rs(187))?,
                    pass: stencil_op(self.rs(188))?,
                }
            } else {
                front
            };
            Some(Stencil {
                reference: self.rs(57) as u8,
                read_mask: self.rs(58) as u8,
                write_mask: self.rs(59) as u8,
                front,
                back,
            })
        } else {
            None
        };
        let blend = if self.rs(27) != 0 {
            Some(Blend {
                color: BlendChannel {
                    src: blend_factor(self.rs(19))?,
                    dst: blend_factor(self.rs(20))?,
                    op: blend_op(self.rs(171))?,
                },
                alpha: if self.rs(206) != 0 {
                    Some(BlendChannel {
                        src: blend_factor(self.rs(207))?,
                        dst: blend_factor(self.rs(208))?,
                        op: blend_op(self.rs(209))?,
                    })
                } else {
                    None
                },
                factor: resources::argb(self.rs(193)),
            })
        } else {
            None
        };
        if !has_depth && (self.rs(7) != 0 || stencil.is_some()) {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(RasterState {
            viewport: self.viewport,
            scissor: (self.rs(174) != 0).then_some(self.scissor),
            cull: match self.rs(22) {
                1 => Cull::None,
                2 => Cull::Clockwise,
                3 => Cull::CounterClockwise,
                _ => return Err(D3DERR_INVALIDCALL),
            },
            depth_enable: self.rs(7) != 0,
            depth_write: has_depth && self.rs(14) != 0,
            depth_func: compare(self.rs(23))?,
            depth_bias: f32::from_bits(self.rs(195)),
            slope_scaled_depth_bias: f32::from_bits(self.rs(175)),
            alpha_test: if self.rs(15) != 0 {
                Some((compare(self.rs(25))?, self.rs(24) as u8))
            } else {
                None
            },
            stencil,
            blend,
            color_write: [
                self.rs(168) as u8,
                self.rs(190) as u8,
                self.rs(191) as u8,
                self.rs(192) as u8,
            ],
        })
    }
    pub(super) fn sampling(&self, vertex: bool) -> Hr<Vec<Sampler>> {
        self.samplers[if vertex { 16..20 } else { 0..16 }]
            .iter()
            .map(|s| {
                Ok(Sampler {
                    address_u: address(s[1])?,
                    address_v: address(s[2])?,
                    mag: filter(s[5])?,
                    min: filter(s[6])?,
                    mip: filter(s[7])?,
                })
            })
            .collect()
    }
    pub(super) fn ffp(&self) -> Hr<FfpState> {
        let mut s = FfpState::new(self.fvf, self.viewport);
        s.world = self.transforms[0];
        s.view = self.transforms[1];
        s.projection = self.transforms[2];
        s.lighting = self.rs(137) != 0;
        s.ambient = resources::argb(self.rs(139));
        s.specular_enable = self.rs(29) != 0;
        if s.specular_enable && self.rs(142) != 0 {
            return Err(D3DERR_NOTAVAILABLE);
        }
        s.normalize_normals = self.rs(143) != 0;
        // The original FFP synthesis models the admitted material-source
        // defaults and infinite-viewer specular lighting.
        if s.lighting
            && (self.rs(141) != 1
                || self.rs(145) != 1
                || self.rs(146) != 2
                || self.rs(147) != 0
                || self.rs(148) != 0)
        {
            return Err(D3DERR_NOTAVAILABLE);
        }
        s.material = material(&self.material);
        for (light, enabled) in self.lights.iter().zip(self.enabled) {
            if enabled {
                s.lights
                    .push(read_light(&light.ok_or(D3DERR_INVALIDCALL)?)?);
            }
        }
        for (i, t) in self.stages.iter().enumerate() {
            let stage = Stage {
                color_op: texture_op(t[1])?,
                alpha_op: texture_op(t[4])?,
                color_arg1: texture_arg(t[2])?,
                color_arg2: texture_arg(t[3])?,
                alpha_arg1: texture_arg(t[5])?,
                alpha_arg2: texture_arg(t[6])?,
                texcoord: t[11] as usize,
            };
            // D3D disables the first stage that needs an unbound texture.
            if stage.color_op == TextureOp::Disable
                || self.textures[i].is_none()
                    && (uses_texture(stage.color_op, stage.color_arg1, stage.color_arg2)
                        || uses_texture(stage.alpha_op, stage.alpha_arg1, stage.alpha_arg2))
            {
                break;
            }
            s.stages.push(stage);
        }
        s.texture_factor = resources::argb(self.rs(60));
        if self.rs(28) != 0 {
            if self.rs(35) != 3 && self.rs(140) != 3 {
                return Err(D3DERR_NOTAVAILABLE);
            }
            s.fog = Some(Fog {
                start: f32::from_bits(self.rs(36)),
                end: f32::from_bits(self.rs(37)),
                color: resources::argb(self.rs(34)),
            });
        }
        Ok(s)
    }
}

fn compare(value: u32) -> Hr<Compare> {
    Ok(match value {
        1 => Compare::Never,
        2 => Compare::Less,
        3 => Compare::Equal,
        4 => Compare::LessEqual,
        5 => Compare::Greater,
        6 => Compare::NotEqual,
        7 => Compare::GreaterEqual,
        8 => Compare::Always,
        _ => return Err(D3DERR_INVALIDCALL),
    })
}
fn stencil_op(value: u32) -> Hr<StencilOp> {
    Ok(match value {
        1 => StencilOp::Keep,
        2 => StencilOp::Zero,
        3 => StencilOp::Replace,
        4 => StencilOp::IncrementSaturate,
        5 => StencilOp::DecrementSaturate,
        6 => StencilOp::Invert,
        7 => StencilOp::Increment,
        8 => StencilOp::Decrement,
        _ => return Err(D3DERR_INVALIDCALL),
    })
}
fn blend_factor(value: u32) -> Hr<BlendFactor> {
    Ok(match value {
        1 => BlendFactor::Zero,
        2 => BlendFactor::One,
        3 => BlendFactor::SrcColor,
        4 => BlendFactor::InvSrcColor,
        5 => BlendFactor::SrcAlpha,
        6 => BlendFactor::InvSrcAlpha,
        7 => BlendFactor::DstAlpha,
        8 => BlendFactor::InvDstAlpha,
        9 => BlendFactor::DstColor,
        10 => BlendFactor::InvDstColor,
        11 => BlendFactor::SrcAlphaSaturate,
        14 => BlendFactor::Factor,
        15 => BlendFactor::InvFactor,
        _ => return Err(D3DERR_INVALIDCALL),
    })
}
fn blend_op(value: u32) -> Hr<BlendOp> {
    Ok(match value {
        1 => BlendOp::Add,
        2 => BlendOp::Subtract,
        3 => BlendOp::ReverseSubtract,
        4 => BlendOp::Min,
        5 => BlendOp::Max,
        _ => return Err(D3DERR_INVALIDCALL),
    })
}
fn sampler_slot(guest: u32) -> Hr<usize> {
    match guest {
        0..=15 => Ok(guest as usize),
        256..=259 => Ok((guest - 256 + 16) as usize),
        _ => Err(D3DERR_INVALIDCALL),
    }
}
fn address(value: u32) -> Hr<Address> {
    Ok(match value {
        1 => Address::Wrap,
        2 => Address::Mirror,
        3 => Address::Clamp,
        _ => return Err(D3DERR_INVALIDCALL),
    })
}
fn filter(value: u32) -> Hr<Filter> {
    Ok(match value {
        0 => Filter::None,
        1 => Filter::Point,
        2 => Filter::Linear,
        _ => return Err(D3DERR_INVALIDCALL),
    })
}
fn uses_texture(op: TextureOp, arg1: TextureArg, arg2: TextureArg) -> bool {
    match op {
        TextureOp::Disable => false,
        TextureOp::SelectArg1 => arg1 == TextureArg::Texture,
        TextureOp::SelectArg2 => arg2 == TextureArg::Texture,
        _ => arg1 == TextureArg::Texture || arg2 == TextureArg::Texture,
    }
}
fn texture_op(value: u32) -> Hr<TextureOp> {
    Ok(match value {
        1 => TextureOp::Disable,
        2 => TextureOp::SelectArg1,
        3 => TextureOp::SelectArg2,
        4 => TextureOp::Modulate,
        5 => TextureOp::Modulate2x,
        7 => TextureOp::Add,
        10 => TextureOp::Subtract,
        24 => TextureOp::DotProduct3,
        _ => return Err(D3DERR_INVALIDCALL),
    })
}
fn texture_arg(value: u32) -> Hr<TextureArg> {
    Ok(match value {
        0 => TextureArg::Diffuse,
        1 => TextureArg::Current,
        2 => TextureArg::Texture,
        3 => TextureArg::TFactor,
        _ => return Err(D3DERR_INVALIDCALL),
    })
}
fn value_is_valid(key: u32, value: u32) -> bool {
    match key {
        7 | 14 | 15 | 27 | 28 | 29 | 52 | 137 | 141 | 142 | 143 | 174 | 185 | 206 => value <= 1,
        136 => value == 1,
        8 => value == 3,
        9 => value == 2,
        19 | 20 | 207 | 208 => blend_factor(value).is_ok(),
        22 => matches!(value, 1..=3),
        23 | 25 | 56 | 189 => compare(value).is_ok(),
        24 | 57 => value <= 255,
        34 | 58 | 59 | 60 | 139 | 193 => true,
        35 | 140 => matches!(value, 0 | 3),
        36 | 37 | 38 | 175 | 195 => f32::from_bits(value).is_finite(),
        53 | 54 | 55 | 186 | 187 | 188 => stencil_op(value).is_ok(),
        145..=148 => value <= 2,
        168 | 190..=192 => value <= 15,
        171 | 209 => blend_op(value).is_ok(),
        _ => false,
    }
}
fn floats(data: &[u8]) -> Vec<f32> {
    data.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect()
}
fn vec4(data: &[f32]) -> Vec4 {
    data.try_into().unwrap()
}
fn material(data: &[u8; 68]) -> Material {
    let v = floats(data);
    Material {
        diffuse: vec4(&v[..4]),
        ambient: vec4(&v[4..8]),
        specular: vec4(&v[8..12]),
        emissive: vec4(&v[12..16]),
        power: v[16],
    }
}
fn read_light(data: &[u8; 104]) -> Hr<Light> {
    let kind = match u32::from_le_bytes(data[..4].try_into().unwrap()) {
        1 => LightKind::Point,
        3 => LightKind::Directional,
        _ => return Err(D3DERR_INVALIDCALL),
    };
    let v = floats(&data[4..]);
    if v.iter().any(|v| !v.is_finite()) || v[18] < 0.0 {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(Light {
        kind,
        diffuse: vec4(&v[..4]),
        specular: vec4(&v[4..8]),
        ambient: vec4(&v[8..12]),
        position: v[12..15].try_into().unwrap(),
        direction: v[15..18].try_into().unwrap(),
        range: v[18],
        attenuation: v[20..23].try_into().unwrap(),
    })
}
fn matrix_kind(value: u32) -> Hr<usize> {
    match value {
        256 => Ok(0),
        2 => Ok(1),
        3 => Ok(2),
        _ => Err(D3DERR_INVALIDCALL),
    }
}
fn matrix(data: &[u8]) -> Hr<Matrix> {
    let v = floats(data);
    if v.len() != 16 || v.iter().any(|x| !x.is_finite()) {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(std::array::from_fn(|i| vec4(&v[4 * i..4 * i + 4])))
}
fn matrix_bytes(m: Matrix) -> Vec<u8> {
    m.into_iter().flatten().flat_map(f32::to_le_bytes).collect()
}
fn product(a: Matrix, b: Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..4).map(|k| a[i][k] * b[k][j]).sum()))
}
fn viewport(data: &[u8]) -> Hr<Viewport> {
    let v: Vec<_> = data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes(*b))
        .collect();
    let (min_depth, max_depth) = (f32::from_bits(v[4]), f32::from_bits(v[5]));
    if v[2] == 0
        || v[3] == 0
        || !(0.0..=1.0).contains(&min_depth)
        || !(min_depth..=1.0).contains(&max_depth)
    {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(Viewport {
        x: v[0],
        y: v[1],
        width: v[2],
        height: v[3],
        min_depth,
        max_depth,
    })
}
fn viewport_bytes(v: Viewport) -> Vec<u8> {
    [
        v.x,
        v.y,
        v.width,
        v.height,
        v.min_depth.to_bits(),
        v.max_depth.to_bits(),
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect()
}
fn rect_bytes(r: Rect) -> Vec<u8> {
    [r.left, r.top, r.right, r.bottom]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Slot {
    Render(u32),
    Stage(usize, u32),
    Sampler(usize, u32),
    Transform(usize),
    Material,
    Light(usize),
    LightEnable(usize),
    Viewport,
    Scissor,
    Layout,
    Vertex,
    Pixel,
    Stream(usize),
    Frequency(usize),
    Indices,
    Texture(usize),
    Constant(bool, u8, usize),
}
pub(super) struct Recording {
    pub(super) pipeline: Pipeline,
    slots: BTreeSet<Slot>,
}
pub(super) struct Block {
    pub(super) pipeline: Pipeline,
    slots: BTreeSet<Slot>,
}
impl Pipeline {
    fn copy_slot(&mut self, source: &Pipeline, slot: Slot) {
        match slot {
            Slot::Render(key) => {
                self.render.insert(key, source.rs(key));
            }
            Slot::Stage(i, key) => self.stages[i][key as usize] = source.stages[i][key as usize],
            Slot::Sampler(i, key) => {
                self.samplers[i][key as usize] = source.samplers[i][key as usize]
            }
            Slot::Transform(i) => self.transforms[i] = source.transforms[i],
            Slot::Material => self.material = source.material,
            Slot::Light(i) => self.lights[i] = source.lights[i],
            Slot::LightEnable(i) => self.enabled[i] = source.enabled[i],
            Slot::Viewport => self.viewport = source.viewport,
            Slot::Scissor => self.scissor = source.scissor,
            Slot::Layout => {
                self.fvf = source.fvf;
                self.declaration = source.declaration;
            }
            Slot::Vertex => self.vertex = source.vertex,
            Slot::Pixel => self.pixel = source.pixel,
            Slot::Stream(i) => {
                self.streams[i].buffer = source.streams[i].buffer;
                self.streams[i].offset = source.streams[i].offset;
                self.streams[i].stride = source.streams[i].stride;
            }
            Slot::Frequency(i) => self.streams[i].frequency = source.streams[i].frequency,
            Slot::Indices => self.indices = source.indices,
            Slot::Texture(i) => self.textures[i] = source.textures[i],
            Slot::Constant(vertex, bank, index) => {
                let (target, from) = if vertex {
                    (&mut self.vs_constants, &source.vs_constants)
                } else {
                    (&mut self.ps_constants, &source.ps_constants)
                };
                match bank {
                    0 => target.float[index] = from.float[index],
                    1 => target.int[index] = from.int[index],
                    _ => target.boolean[index] = from.boolean[index],
                }
            }
        }
    }
    fn snapshot(&self, slots: BTreeSet<Slot>) -> Block {
        let mut pipeline = Pipeline::new(self.viewport.width, self.viewport.height, false);
        for &slot in &slots {
            pipeline.copy_slot(self, slot);
        }
        Block { pipeline, slots }
    }
}
fn builtin_slots(ty: u32) -> Hr<BTreeSet<Slot>> {
    if !(1..=3).contains(&ty) {
        return Err(D3DERR_INVALIDCALL);
    }
    // Microsoft Learn, Saving Pixel States and Saving Vertex States with a
    // StateBlock. Some states occur in both documented groups.
    let all = ty == 1;
    let pixel = ty != 3;
    let vertex = ty != 2;
    let pixel_states = [
        7, 8, 9, 14, 15, 19, 20, 23, 24, 25, 27, 28, 29, 36, 37, 38, 52, 53, 54, 55, 56, 57, 58,
        59, 60, 142, 145, 146, 147, 148, 168, 171, 174, 175, 185, 186, 187, 188, 189, 190, 191,
        192, 193, 195, 206, 207, 208, 209,
    ];
    let vertex_states = [
        22, 28, 34, 35, 36, 37, 38, 136, 137, 139, 140, 141, 142, 143, 145, 146, 147, 148,
    ];
    let mut result = BTreeSet::new();
    for &(key, _) in RENDER_DEFAULTS {
        if all || pixel && pixel_states.contains(&key) || vertex && vertex_states.contains(&key) {
            result.insert(Slot::Render(key));
        }
    }
    if pixel {
        result.insert(Slot::Pixel);
        for i in 0..16 {
            for key in [1, 2, 3, 5, 6, 7] {
                result.insert(Slot::Sampler(i, key));
            }
        }
        for i in 0..4 {
            for key in [1, 2, 3, 4, 5, 6, 11] {
                result.insert(Slot::Stage(i, key));
            }
        }
    }
    if vertex {
        result.extend([Slot::Vertex, Slot::Layout]);
        for i in 0..8 {
            result.extend([Slot::Frequency(i), Slot::Light(i), Slot::LightEnable(i)]);
        }
        for i in 0..4 {
            result.insert(Slot::Stage(i, 11));
        }
        for i in 16..20 {
            for key in [1, 2, 3, 5, 6, 7] {
                result.insert(Slot::Sampler(i, key));
            }
        }
    }
    if all {
        result.extend([Slot::Scissor, Slot::Indices, Slot::Material, Slot::Viewport]);
        for i in 0..20 {
            result.insert(Slot::Texture(i));
        }
        for i in 0..8 {
            result.insert(Slot::Stream(i));
        }
        for i in 0..3 {
            result.insert(Slot::Transform(i));
        }
    }
    for (enabled, stage, max) in [(pixel, false, 224), (vertex, true, 256)] {
        if enabled {
            for bank in 0..3 {
                for i in 0..if bank == 0 { max } else { 16 } {
                    result.insert(Slot::Constant(stage, bank, i));
                }
            }
        }
    }
    Ok(result)
}
impl Device {
    fn set_slot(&mut self, slot: Slot) -> &mut Pipeline {
        if let Some(recording) = &mut self.recording {
            recording.slots.insert(slot);
            &mut recording.pipeline
        } else {
            &mut self.pipeline
        }
    }
    fn set_constants(
        &mut self,
        vertex: bool,
        bank: u8,
        start: usize,
        count: usize,
        data: &[u8],
    ) -> Hr<()> {
        let limit = if bank == 0 {
            if vertex { 256 } else { 224 }
        } else {
            16
        };
        let size = if bank == 2 { 4 } else { 16 };
        if start.checked_add(count).is_none_or(|end| end > limit) || data.len() != count * size {
            return Err(D3DERR_INVALIDCALL);
        }
        if bank == 0 && floats(data).iter().any(|x| !x.is_finite()) {
            return Err(D3DERR_INVALIDCALL);
        }
        for (index, chunk) in data.chunks_exact(size).enumerate() {
            let index = start + index;
            let pipe = self.set_slot(Slot::Constant(vertex, bank, index));
            let constants = if vertex {
                &mut pipe.vs_constants
            } else {
                &mut pipe.ps_constants
            };
            match bank {
                0 => constants.float[index] = vec4(&floats(chunk)),
                1 => {
                    constants.int[index] = std::array::from_fn(|j| {
                        i32::from_le_bytes(chunk[4 * j..4 * j + 4].try_into().unwrap())
                    })
                }
                _ => constants.boolean[index] = u32::from_le_bytes(chunk.try_into().unwrap()) != 0,
            }
        }
        Ok(())
    }
}
impl D3d9 {
    pub(super) fn block_method(
        &mut self,
        id: u64,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
    ) -> Hr<u64> {
        let owner = self.object(id)?.owner.ok_or(D3DERR_INVALIDCALL)?;
        if method == "GetDevice" {
            return self.return_ref(memory, args.rdx, Some(owner));
        }
        if self.device(owner)?.recording.is_some() {
            return Err(D3DERR_INVALIDCALL);
        }
        match method {
            "Capture" => {
                let snapshot = self.device(owner)?.pipeline.clone();
                let Kind::StateBlock(block) = &mut self.object_mut(id)?.kind else {
                    return Err(D3DERR_INVALIDCALL);
                };
                for &slot in &block.slots {
                    block.pipeline.copy_slot(&snapshot, slot);
                }
            }
            "Apply" => {
                let Kind::StateBlock(block) = &self.object(id)?.kind else {
                    return Err(D3DERR_INVALIDCALL);
                };
                let (snapshot, slots) = (block.pipeline.clone(), block.slots.clone());
                let pipeline = &mut self.device_mut(owner)?.pipeline;
                for slot in slots {
                    pipeline.copy_slot(&snapshot, slot);
                }
            }
            _ => return Err(E_NOTIMPL),
        }
        Ok(S_OK)
    }

    pub(super) fn state_method(
        &mut self,
        id: u64,
        method: &str,
        a: &Win64Args,
        m: &mut GuestMemory,
    ) -> Option<Hr<u64>> {
        let result = (|| {
            let u = a.rdx as u32;
            let v = a.r8 as u32;
            let slot = usize::try_from(u).map_err(|_| D3DERR_INVALIDCALL)?;
            match method {
                "SetRenderState" => {
                    if !value_is_valid(u, v) {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    self.device_mut(id)?
                        .set_slot(Slot::Render(u))
                        .render
                        .insert(u, v);
                }
                "GetRenderState" => dword(
                    m,
                    a.r8,
                    *self
                        .device(id)?
                        .pipeline
                        .render
                        .get(&u)
                        .ok_or(D3DERR_INVALIDCALL)?,
                )?,
                "SetTextureStageState" | "GetTextureStageState" => {
                    if slot >= 4 || !matches!(v, 1..=6 | 11) {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    if method == "SetTextureStageState" {
                        let value = a.r9 as u32;
                        let valid = match v {
                            1 | 4 => texture_op(value).is_ok(),
                            2 | 3 | 5 | 6 => texture_arg(value).is_ok(),
                            11 => value < 4,
                            _ => false,
                        };
                        if !valid {
                            return Err(D3DERR_INVALIDCALL);
                        }
                        self.device_mut(id)?.set_slot(Slot::Stage(slot, v)).stages[slot]
                            [v as usize] = value;
                    } else {
                        dword(m, a.r9, self.device(id)?.pipeline.stages[slot][v as usize])?;
                    }
                }
                "SetSamplerState" | "GetSamplerState" => {
                    let slot = sampler_slot(u)?;
                    if !matches!(v,1..=3|5..=7) {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    if method == "SetSamplerState" {
                        let value = a.r9 as u32;
                        if !(if v <= 3 {
                            address(value).is_ok()
                        } else {
                            filter(value).is_ok() && (v == 7 || value != 0)
                        }) {
                            return Err(D3DERR_INVALIDCALL);
                        }
                        self.device_mut(id)?
                            .set_slot(Slot::Sampler(slot, v))
                            .samplers[slot][v as usize] = value;
                    } else {
                        dword(
                            m,
                            a.r9,
                            self.device(id)?.pipeline.samplers[slot][v as usize],
                        )?;
                    }
                }
                "SetTransform" | "MultiplyTransform" => {
                    let kind = matrix_kind(u)?;
                    let value = matrix(&bytes(m, a.r8, 64)?)?;
                    let d = self.device_mut(id)?;
                    let pipe = d.set_slot(Slot::Transform(kind));
                    pipe.transforms[kind] = if method == "MultiplyTransform" {
                        product(pipe.transforms[kind], value)
                    } else {
                        value
                    };
                }
                "GetTransform" => put(
                    m,
                    a.r8,
                    &matrix_bytes(self.device(id)?.pipeline.transforms[matrix_kind(u)?]),
                )?,
                "SetMaterial" => {
                    let value: [u8; 68] = bytes(m, a.rdx, 68)?.try_into().unwrap();
                    let data = material(&value);
                    if floats(&value).iter().any(|v| !v.is_finite()) || data.power < 0.0 {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    self.device_mut(id)?.set_slot(Slot::Material).material = value;
                }
                "GetMaterial" => put(m, a.rdx, &self.device(id)?.pipeline.material)?,
                "SetLight" => {
                    if slot >= 8 {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let value: [u8; 104] = bytes(m, a.r8, 104)?.try_into().unwrap();
                    read_light(&value)?;
                    self.device_mut(id)?.set_slot(Slot::Light(slot)).lights[slot] = Some(value);
                }
                "GetLight" => put(
                    m,
                    a.r8,
                    self.device(id)?
                        .pipeline
                        .lights
                        .get(slot)
                        .and_then(Option::as_ref)
                        .ok_or(D3DERR_INVALIDCALL)?,
                )?,
                "LightEnable" => {
                    if slot >= 8 || v > 1 {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let d = self.device_mut(id)?;
                    if v == 1
                        && d.recording
                            .as_ref()
                            .map_or(&d.pipeline, |r| &r.pipeline)
                            .lights[slot]
                            .is_none()
                    {
                        let mut light = [0; 104];
                        light[..4].copy_from_slice(&3u32.to_le_bytes());
                        for offset in [4, 8, 12, 72] {
                            light[offset..offset + 4].copy_from_slice(&1.0f32.to_le_bytes());
                        }
                        d.set_slot(Slot::Light(slot)).lights[slot] = Some(light);
                    }
                    d.set_slot(Slot::LightEnable(slot)).enabled[slot] = v != 0;
                }
                "GetLightEnable" => dword(
                    m,
                    a.r8,
                    if *self
                        .device(id)?
                        .pipeline
                        .enabled
                        .get(slot)
                        .ok_or(D3DERR_INVALIDCALL)?
                    {
                        128
                    } else {
                        0
                    },
                )?,
                "SetViewport" => {
                    let view = viewport(&bytes(m, a.rdx, 24)?)?;
                    let target = self.device(id)?.targets[0].ok_or(D3DERR_INVALIDCALL)?;
                    let image = self.image(target, id)?;
                    let desc = image.lock().expect("surface").desc;
                    if view
                        .x
                        .checked_add(view.width)
                        .is_none_or(|n| n > desc.width)
                        || view
                            .y
                            .checked_add(view.height)
                            .is_none_or(|n| n > desc.height)
                    {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    self.device_mut(id)?.set_slot(Slot::Viewport).viewport = view;
                }
                "GetViewport" => put(
                    m,
                    a.rdx,
                    &viewport_bytes(self.device(id)?.pipeline.viewport),
                )?,
                "SetScissorRect" => {
                    let r = rect(m, a.rdx)?.ok_or(D3DERR_INVALIDCALL)?;
                    self.device_mut(id)?.set_slot(Slot::Scissor).scissor = r;
                }
                "GetScissorRect" => put(m, a.rdx, &rect_bytes(self.device(id)?.pipeline.scissor))?,
                "SetFVF" => {
                    ffp::fvf_declaration(u).map_err(|_| D3DERR_INVALIDCALL)?;
                    let p = self.device_mut(id)?.set_slot(Slot::Layout);
                    p.fvf = u;
                    p.declaration = None;
                }
                "GetFVF" => dword(m, a.rdx, self.device(id)?.pipeline.fvf)?,
                "SetVertexDeclaration" => {
                    self.verify_owner(a.rdx, id, &[Interface::Declaration])?;
                    let p = self.device_mut(id)?.set_slot(Slot::Layout);
                    p.fvf = 0;
                    p.declaration = (a.rdx != 0).then_some(a.rdx);
                }
                "GetVertexDeclaration" => {
                    let value = self.device(id)?.pipeline.declaration;
                    return self.return_ref(m, a.rdx, value);
                }
                "SetVertexShader" | "SetPixelShader" => {
                    let vertex = method == "SetVertexShader";
                    self.verify_owner(
                        a.rdx,
                        id,
                        &[if vertex {
                            Interface::VertexShader
                        } else {
                            Interface::PixelShader
                        }],
                    )?;
                    let p = self.device_mut(id)?.set_slot(if vertex {
                        Slot::Vertex
                    } else {
                        Slot::Pixel
                    });
                    if vertex {
                        p.vertex = (a.rdx != 0).then_some(a.rdx);
                    } else {
                        p.pixel = (a.rdx != 0).then_some(a.rdx);
                    }
                }
                "GetVertexShader" | "GetPixelShader" => {
                    let p = &self.device(id)?.pipeline;
                    let value = if method == "GetVertexShader" {
                        p.vertex
                    } else {
                        p.pixel
                    };
                    return self.return_ref(m, a.rdx, value);
                }
                "SetTexture" => {
                    let slot = sampler_slot(u)?;
                    self.verify_owner(a.r8, id, &[Interface::Texture, Interface::CubeTexture])?;
                    if a.r8 != 0 {
                        let Kind::Texture(texture) = &self.object(a.r8)?.kind else {
                            return Err(D3DERR_INVALIDCALL);
                        };
                        if texture.pool > resources::MANAGED {
                            return Err(D3DERR_INVALIDCALL);
                        }
                    }
                    self.device_mut(id)?.set_slot(Slot::Texture(slot)).textures[slot] =
                        (a.r8 != 0).then_some(a.r8);
                }
                "GetTexture" => {
                    let slot = sampler_slot(u)?;
                    let value = *self
                        .device(id)?
                        .pipeline
                        .textures
                        .get(slot)
                        .ok_or(D3DERR_INVALIDCALL)?;
                    return self.return_ref(m, a.r8, value);
                }
                "SetIndices" => {
                    self.verify_owner(a.rdx, id, &[Interface::IndexBuffer])?;
                    if a.rdx != 0 {
                        let Kind::Buffer(buffer) = &self.object(a.rdx)?.kind else {
                            return Err(D3DERR_INVALIDCALL);
                        };
                        if buffer.pool > resources::MANAGED {
                            return Err(D3DERR_INVALIDCALL);
                        }
                    }
                    self.device_mut(id)?.set_slot(Slot::Indices).indices =
                        (a.rdx != 0).then_some(a.rdx);
                }
                "GetIndices" => {
                    let value = self.device(id)?.pipeline.indices;
                    return self.return_ref(m, a.rdx, value);
                }
                "SetStreamSource" => {
                    let stride = arg(a, m, 4)? as u32 as usize;
                    if slot >= 8 || stride > 2048 || a.r8 != 0 && stride == 0 {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    self.verify_owner(a.r8, id, &[Interface::VertexBuffer])?;
                    if a.r8 != 0 {
                        let Kind::Buffer(buffer) = &self.object(a.r8)?.kind else {
                            return Err(D3DERR_INVALIDCALL);
                        };
                        if a.r9 as u32 as usize >= buffer.bytes.len()
                            || buffer.pool > resources::MANAGED
                        {
                            return Err(D3DERR_INVALIDCALL);
                        }
                    }
                    let stream =
                        &mut self.device_mut(id)?.set_slot(Slot::Stream(slot)).streams[slot];
                    stream.buffer = (a.r8 != 0).then_some(a.r8);
                    stream.offset = a.r9 as u32 as usize;
                    stream.stride = stride;
                }
                "GetStreamSource" => {
                    let stream = *self
                        .device(id)?
                        .pipeline
                        .streams
                        .get(slot)
                        .ok_or(D3DERR_INVALIDCALL)?;
                    let stride = arg(a, m, 4)?;
                    if !m.can_write(a.r8, 8) || !m.can_write(a.r9, 4) || !m.can_write(stride, 4) {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    dword(m, a.r9, stream.offset as u32)?;
                    dword(m, stride, stream.stride as u32)?;
                    return self.return_ref(m, a.r8, stream.buffer);
                }
                "SetStreamSourceFreq" => {
                    if slot >= 8
                        || !(v == 1
                            || (if slot == 0 {
                                v & 0xc0000000 == 0x40000000
                            } else {
                                v & 0xc0000000 == 0x80000000
                            }) && v & 0x3fffffff != 0)
                    {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    self.device_mut(id)?.set_slot(Slot::Frequency(slot)).streams[slot].frequency =
                        v;
                }
                "GetStreamSourceFreq" => dword(
                    m,
                    a.r8,
                    self.device(id)?
                        .pipeline
                        .streams
                        .get(slot)
                        .ok_or(D3DERR_INVALIDCALL)?
                        .frequency,
                )?,
                "CreateStateBlock" => {
                    if self.device(id)?.recording.is_some() || !m.can_write(a.r8, 8) {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let block = self.device(id)?.pipeline.snapshot(builtin_slots(u)?);
                    let obj = self.create(
                        m,
                        Interface::StateBlock,
                        Kind::StateBlock(Box::new(block)),
                        Some(id),
                        1,
                    )?;
                    ptr(m, a.r8, obj)?;
                }
                "BeginStateBlock" => {
                    let device = self.device_mut(id)?;
                    if device.recording.is_some() {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    device.recording = Some(Recording {
                        pipeline: device.pipeline.clone(),
                        slots: BTreeSet::new(),
                    });
                }
                "EndStateBlock" => {
                    if !m.can_write(a.rdx, 8) {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let record = self
                        .device(id)?
                        .recording
                        .as_ref()
                        .ok_or(D3DERR_INVALIDCALL)?;
                    let block = record.pipeline.snapshot(record.slots.clone());
                    let obj = self.create(
                        m,
                        Interface::StateBlock,
                        Kind::StateBlock(Box::new(block)),
                        Some(id),
                        1,
                    )?;
                    self.device_mut(id)?.recording = None;
                    ptr(m, a.rdx, obj)?;
                }
                _ if method.starts_with("SetVertexShaderConstant")
                    || method.starts_with("SetPixelShaderConstant")
                    || method.starts_with("GetVertexShaderConstant")
                    || method.starts_with("GetPixelShaderConstant") =>
                {
                    let vertex = method.contains("Vertex");
                    let bank = match method.as_bytes().last() {
                        Some(b'F') => 0,
                        Some(b'I') => 1,
                        Some(b'B') => 2,
                        _ => return Err(E_NOTIMPL),
                    };
                    let count = a.r9 as u32 as usize;
                    let limit = if bank == 0 {
                        if vertex { 256 } else { 224 }
                    } else {
                        16
                    };
                    let size = if bank == 2 { 4 } else { 16 };
                    if slot.checked_add(count).is_none_or(|n| n > limit) {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    if method.starts_with("Set") {
                        let data = bytes(m, a.r8, count * size)?;
                        self.device_mut(id)?
                            .set_constants(vertex, bank, slot, count, &data)?;
                    } else {
                        let pipe = &self.device(id)?.pipeline;
                        let c = if vertex {
                            &pipe.vs_constants
                        } else {
                            &pipe.ps_constants
                        };
                        let data: Vec<u8> = match bank {
                            0 => c.float[slot..slot + count]
                                .iter()
                                .flatten()
                                .flat_map(|x| x.to_le_bytes())
                                .collect(),
                            1 => c.int[slot..slot + count]
                                .iter()
                                .flatten()
                                .flat_map(|x| x.to_le_bytes())
                                .collect(),
                            _ => c.boolean[slot..slot + count]
                                .iter()
                                .flat_map(|x| u32::from(*x).to_le_bytes())
                                .collect(),
                        };
                        if count != 0 {
                            put(m, a.r8, &data)?;
                        }
                    }
                }
                _ => return Err(E_NOTIMPL),
            }
            Ok(S_OK)
        })();
        // Unhandled methods go to the resource or draw dispatch.
        (result != Err(E_NOTIMPL)).then_some(result)
    }
}
