// SPDX-License-Identifier: GPL-3.0-or-later
//! Fixed-function state lowered into the same shader instructions used for SM3.
//! Public reference: https://learn.microsoft.com/en-us/windows/win32/direct3d9/fixed-function-pipeline

use crate::bytecode::{
    Declaration, Dest, Instruction, Modifier, Op, Register, RegisterKind, Shader, Source,
    Stage as ShaderStage, Usage,
};
use crate::interp::{Constants, Vec4};
use crate::raster::{RasterError, VertexElement, VertexFormat, Viewport};
pub type Matrix = [[f32; 4]; 4];
pub const IDENTITY: Matrix = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];
pub const FVF_XYZ: u32 = 0x002;
pub const FVF_XYZRHW: u32 = 0x004;
pub const FVF_NORMAL: u32 = 0x010;
pub const FVF_DIFFUSE: u32 = 0x040;
pub const FVF_SPECULAR: u32 = 0x080;
fn error(message: &str) -> RasterError {
    RasterError(message.to_owned())
}
#[derive(Clone, Copy, Debug)]
pub struct Material {
    pub diffuse: Vec4,
    pub ambient: Vec4,
    pub specular: Vec4,
    pub emissive: Vec4,
    pub power: f32,
}
impl Default for Material {
    fn default() -> Self {
        Self {
            diffuse: [1.; 4],
            ambient: [1.; 4],
            specular: [0.; 4],
            emissive: [0.; 4],
            power: 0.,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightKind {
    Directional,
    Point,
}
#[derive(Clone, Copy, Debug)]
pub struct Light {
    pub kind: LightKind,
    pub diffuse: Vec4,
    pub specular: Vec4,
    pub ambient: Vec4,
    pub position: [f32; 3],
    pub direction: [f32; 3],
    pub range: f32,
    pub attenuation: [f32; 3],
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureOp {
    Disable,
    SelectArg1,
    SelectArg2,
    Modulate,
    Modulate2x,
    Add,
    Subtract,
    DotProduct3,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureArg {
    Texture,
    Diffuse,
    Current,
    TFactor,
}
#[derive(Clone, Copy, Debug)]
pub struct Stage {
    pub color_op: TextureOp,
    pub alpha_op: TextureOp,
    pub color_arg1: TextureArg,
    pub color_arg2: TextureArg,
    pub alpha_arg1: TextureArg,
    pub alpha_arg2: TextureArg,
    pub texcoord: usize,
}
impl Default for Stage {
    fn default() -> Self {
        Self {
            color_op: TextureOp::Disable,
            alpha_op: TextureOp::Disable,
            color_arg1: TextureArg::Texture,
            color_arg2: TextureArg::Current,
            alpha_arg1: TextureArg::Texture,
            alpha_arg2: TextureArg::Current,
            texcoord: 0,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Fog {
    pub start: f32,
    pub end: f32,
    pub color: Vec4,
}
#[derive(Clone, Debug)]
pub struct FfpState {
    pub fvf: u32,
    pub world: Matrix,
    pub view: Matrix,
    pub projection: Matrix,
    pub viewport: Viewport,
    pub lighting: bool,
    pub ambient: Vec4,
    pub material: Material,
    pub lights: Vec<Light>,
    pub stages: Vec<Stage>,
    pub texture_factor: Vec4,
    pub fog: Option<Fog>,
    pub specular_enable: bool,
    pub normalize_normals: bool,
}
impl FfpState {
    pub fn new(fvf: u32, viewport: Viewport) -> Self {
        Self {
            fvf,
            world: IDENTITY,
            view: IDENTITY,
            projection: IDENTITY,
            viewport,
            lighting: true,
            ambient: [0.; 4],
            material: Material::default(),
            lights: Vec::new(),
            stages: Vec::new(),
            texture_factor: [1.; 4],
            fog: None,
            specular_enable: false,
            normalize_normals: false,
        }
    }
}
fn fvf_fields(fvf: u32) -> Result<Vec<(VertexFormat, Usage, u8)>, RasterError> {
    let position = fvf & 0x00e;
    let n = (fvf >> 8) & 15;
    if !matches!(position, FVF_XYZ | FVF_XYZRHW)
        || n > 4
        || fvf & !(0xff00_0000 | 0x00ff_0000 | 0xf00 | 0x0de) != 0
        || position == FVF_XYZRHW && fvf & FVF_NORMAL != 0
        || fvf & 0xffff0000 & !(((1u32 << (n * 2)) - 1) << 16) != 0
    {
        return Err(error("unsupported FVF layout"));
    }
    let mut fields = vec![(
        if position == FVF_XYZ {
            VertexFormat::Float3
        } else {
            VertexFormat::Float4
        },
        if position == FVF_XYZ {
            Usage::Position
        } else {
            Usage::PositionT
        },
        0,
    )];
    for (bit, format, usage, index) in [
        (FVF_NORMAL, VertexFormat::Float3, Usage::Normal, 0),
        (FVF_DIFFUSE, VertexFormat::D3dColor, Usage::Color, 0),
        (FVF_SPECULAR, VertexFormat::D3dColor, Usage::Color, 1),
    ] {
        if fvf & bit != 0 {
            fields.push((format, usage, index));
        }
    }
    for i in 0..n {
        let format = match (fvf >> (16 + i * 2)) & 3 {
            0 => VertexFormat::Float2,
            1 => VertexFormat::Float3,
            2 => VertexFormat::Float4,
            _ => VertexFormat::Float1,
        };
        fields.push((format, Usage::TexCoord, i as u8));
    }
    Ok(fields)
}
pub fn fvf_declaration(fvf: u32) -> Result<Vec<VertexElement>, RasterError> {
    Ok(fvf_semantics(fvf)?
        .into_iter()
        .map(|(element, _, _)| element)
        .collect())
}

/// The same ordered FVF storage layout, paired with declaration semantics.
pub fn fvf_semantics(fvf: u32) -> Result<Vec<(VertexElement, Usage, u8)>, RasterError> {
    let mut offset = 0;
    Ok(fvf_fields(fvf)?
        .into_iter()
        .enumerate()
        .map(|(register, (format, usage, index))| {
            let element = VertexElement {
                stream: 0,
                offset,
                format,
                register,
            };
            offset += format.size();
            (element, usage, index)
        })
        .collect())
}
fn mul_matrix(a: Matrix, b: Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..4).map(|k| a[i][k] * b[k][j]).sum()))
}
fn transpose(a: Matrix) -> Matrix {
    std::array::from_fn(|i| std::array::from_fn(|j| a[j][i]))
}
fn inverse(a: Matrix) -> Result<Matrix, RasterError> {
    let mut a: [[f32; 8]; 4] = std::array::from_fn(|i| {
        std::array::from_fn(|j| if j < 4 { a[i][j] } else { IDENTITY[i][j - 4] })
    });
    for i in 0..4 {
        let p = (i..4)
            .max_by(|&p, &q| a[p][i].abs().total_cmp(&a[q][i].abs()))
            .ok_or_else(|| error("singular matrix"))?;
        if a[p][i].abs() < 1e-20 {
            return Err(error("singular normal matrix"));
        }
        a.swap(i, p);
        let div = a[i][i];
        a[i] = a[i].map(|x| x / div);
        let row = a[i];
        for (j, v) in a.iter_mut().enumerate() {
            if i != j {
                let factor = v[i];
                for (x, y) in v.iter_mut().zip(row) {
                    *x -= factor * y;
                }
            }
        }
    }
    Ok(a.map(|a| [a[4], a[5], a[6], a[7]]))
}
fn vector3(v: [f32; 3], w: f32) -> Vec4 {
    [v[0], v[1], v[2], w]
}
fn normalized(v: [f32; 3]) -> Result<Vec4, RasterError> {
    let mag = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if mag == 0. || !mag.is_finite() {
        return Err(error("invalid light direction"));
    }
    Ok(vector3(v.map(|x| x / mag), 0.))
}
struct Builder {
    shader: Shader,
    constants: Constants,
    next: u16,
}
fn r(kind: RegisterKind, index: u16) -> Source {
    Source::new(Register::new(kind, index))
}
fn temp(index: u16) -> Source {
    r(RegisterKind::Temp, index)
}
fn out(index: u16) -> Source {
    r(RegisterKind::Output, index)
}
fn src_input(index: u16) -> Source {
    r(RegisterKind::Input, index)
}
fn scalar(mut s: Source, c: u8) -> Source {
    s.swizzle = [c; 4];
    s
}
fn neg(mut s: Source) -> Source {
    s.modifier = Modifier::Neg;
    s
}
impl Builder {
    fn new(stage: ShaderStage) -> Self {
        Self {
            shader: Shader {
                stage,
                major: 3,
                minor: 0,
                instructions: Vec::new(),
                declarations: Vec::new(),
                constants: Vec::new(),
            },
            constants: Constants::default(),
            next: 0,
        }
    }
    fn constant(&mut self, value: Vec4) -> Source {
        let c = self.next;
        self.next += 1;
        self.constants.float[c as usize] = value;
        r(RegisterKind::Const, c)
    }
    fn matrix(&mut self, matrix: Matrix) -> Source {
        let start = self.next;
        for row in matrix {
            self.constant(row);
        }
        r(RegisterKind::Const, start)
    }
    fn declare(&mut self, s: Source, usage: Usage, index: u8) {
        self.shader.declarations.push(Declaration {
            register: s.register,
            usage,
            index,
        });
    }
    fn write(&mut self, op: Op, target: Source, mask: u8, sat: bool, src: &[Source]) {
        let offset = self.shader.instructions.len();
        self.shader.instructions.push(Instruction {
            op,
            dst: Some(Dest {
                register: target.register,
                mask,
                saturate: sat,
                shift: 0,
            }),
            src: src.to_vec(),
            literal: Vec::new(),
            comparison: None,
            predicate: None,
            offset,
        });
    }
    fn set(&mut self, op: Op, target: Source, src: &[Source]) {
        self.write(op, target, 15, false, src);
    }
    fn finish(self) -> (Shader, Constants) {
        (self.shader, self.constants)
    }
}
fn arg(
    argument: TextureArg,
    input: Source,
    current: Source,
    texture: Source,
    factor: Source,
) -> Source {
    match argument {
        TextureArg::Texture => texture,
        TextureArg::Diffuse => input,
        TextureArg::Current => current,
        TextureArg::TFactor => factor,
    }
}
fn operation(
    b: &mut Builder,
    op: TextureOp,
    target: Source,
    mask: u8,
    [a, c]: [Source; 2],
    [two, one]: [Source; 2],
) {
    match op {
        TextureOp::Disable => {}
        TextureOp::SelectArg1 => b.write(Op::Mov, target, mask, true, &[a]),
        TextureOp::SelectArg2 => b.write(Op::Mov, target, mask, true, &[c]),
        TextureOp::Modulate => b.write(Op::Mul, target, mask, true, &[a, c]),
        TextureOp::Modulate2x => {
            b.set(Op::Mul, temp(4), &[a, c]);
            b.write(Op::Mul, target, mask, true, &[temp(4), two]);
        }
        TextureOp::Add => b.write(Op::Add, target, mask, true, &[a, c]),
        TextureOp::Subtract => b.write(Op::Sub, target, mask, true, &[a, c]),
        TextureOp::DotProduct3 => {
            b.set(Op::Mad, temp(4), &[a, two, neg(one)]);
            b.set(Op::Mad, temp(5), &[c, two, neg(one)]);
            b.write(Op::Dp3, target, mask, true, &[temp(4), temp(5)]);
        }
    }
}

/// Compile a bounded fixed-function pipeline to paired SM3 programs and constants.
pub fn synthesize(s: &FfpState) -> Result<(Shader, Constants, Shader, Constants), RasterError> {
    if s.lights.len() > 8 || s.stages.len() > 4 {
        return Err(error("fixed-function light or stage limit"));
    }
    let fields = fvf_fields(s.fvf)?;
    let lookup = |usage: Usage, index: u8| {
        fields
            .iter()
            .position(|&(_, u, i)| u == usage && i == index)
            .map(|i| src_input(i as u16))
    };
    let pretransformed = s.fvf & 0x00e == FVF_XYZRHW;
    let mut v = Builder::new(ShaderStage::Vertex);
    for (i, &(_, usage, index)) in fields.iter().enumerate() {
        v.declare(src_input(i as u16), usage, index);
    }
    v.declare(out(0), Usage::Position, 0);
    let one = v.constant([1.; 4]);
    let zero = v.constant([0.; 4]);
    let world_view = mul_matrix(s.world, s.view);
    if pretransformed {
        let vp = s.viewport;
        if vp.width == 0 || vp.height == 0 || vp.max_depth <= vp.min_depth {
            return Err(error("invalid pretransformed viewport"));
        }
        let scale = v.constant([
            2. / vp.width as f32,
            -2. / vp.height as f32,
            1. / (vp.max_depth - vp.min_depth),
            0.,
        ]);
        let offset = v.constant([
            -1. - 2. * vp.x as f32 / vp.width as f32,
            1. + 2. * vp.y as f32 / vp.height as f32,
            -vp.min_depth / (vp.max_depth - vp.min_depth),
            1.,
        ]);
        v.set(Op::Mad, temp(0), &[src_input(0), scale, offset]);
        v.set(Op::Rcp, temp(1), &[scalar(src_input(0), 3)]);
        v.set(Op::Mul, out(0), &[temp(0), temp(1)]);
    } else {
        let matrix = v.matrix(transpose(world_view));
        v.set(Op::M4x4, temp(0), &[src_input(0), matrix]);
        let matrix = v.matrix(transpose(s.projection));
        v.set(Op::M4x4, out(0), &[temp(0), matrix]);
    }
    v.declare(out(1), Usage::Color, 0);
    v.declare(out(2), Usage::Color, 1);
    if s.lighting && !pretransformed {
        let normal = lookup(Usage::Normal, 0).ok_or_else(|| error("lighting requires normal"))?;
        let normal_matrix = v.matrix(inverse(world_view)?);
        v.set(Op::M3x3, temp(2), &[normal, normal_matrix]);
        if s.normalize_normals {
            v.set(Op::Nrm, temp(2), &[temp(2)]);
        }
        let ambient = v.constant(s.ambient);
        let ambient_mat = v.constant(s.material.ambient);
        let diffuse_mat = lookup(Usage::Color, 0).unwrap_or_else(|| v.constant(s.material.diffuse));
        let specular_mat =
            lookup(Usage::Color, 1).unwrap_or_else(|| v.constant(s.material.specular));
        let emissive = v.constant(s.material.emissive);
        v.set(Op::Mad, temp(3), &[ambient, ambient_mat, emissive]);
        v.set(Op::Mov, temp(4), &[zero]);
        let eye = v.constant([0., 0., -1., 0.]);
        let power = v.constant([s.material.power.clamp(0., 128.); 4]);
        for light in &s.lights {
            match light.kind {
                LightKind::Directional => {
                    let dir = normalized(light.direction)?;
                    let view_direction =
                        std::array::from_fn(|j| (0..3).map(|i| dir[i] * s.view[i][j]).sum::<f32>());
                    let direction = v.constant(normalized(view_direction.map(|x| -x))?);
                    v.set(Op::Mov, temp(5), &[direction]);
                    v.set(Op::Mov, temp(6), &[one]);
                }
                LightKind::Point => {
                    let pos = vector3(light.position, 1.);
                    let position = v.constant(std::array::from_fn(|j| {
                        (0..4).map(|i| pos[i] * s.view[i][j]).sum()
                    }));
                    let attenuation = v.constant(vector3(light.attenuation, 0.));
                    let range = v.constant([light.range; 4]);
                    v.set(Op::Sub, temp(5), &[position, temp(0)]);
                    v.set(Op::Dp3, temp(7), &[temp(5), temp(5)]);
                    let epsilon = v.constant([1e-20; 4]);
                    v.set(Op::Max, temp(7), &[temp(7), epsilon]);
                    v.set(Op::Rsq, temp(8), &[temp(7)]);
                    v.set(Op::Mul, temp(5), &[temp(5), temp(8)]);
                    v.set(Op::Rcp, temp(8), &[temp(8)]);
                    v.set(Op::Sge, temp(9), &[range, temp(8)]);
                    v.set(Op::Mul, temp(6), &[temp(7), scalar(attenuation, 2)]);
                    v.set(
                        Op::Mad,
                        temp(6),
                        &[temp(8), scalar(attenuation, 1), temp(6)],
                    );
                    v.set(Op::Add, temp(6), &[temp(6), scalar(attenuation, 0)]);
                    v.set(Op::Rcp, temp(6), &[temp(6)]);
                    v.set(Op::Mul, temp(6), &[temp(6), temp(9)]);
                }
            }
            let light_diffuse = v.constant(light.diffuse);
            let light_ambient = v.constant(light.ambient);
            v.set(Op::Dp3, temp(7), &[temp(2), temp(5)]);
            v.set(Op::Max, temp(7), &[temp(7), zero]);
            v.set(Op::Mul, temp(8), &[light_diffuse, diffuse_mat]);
            v.set(Op::Mul, temp(9), &[light_ambient, ambient_mat]);
            v.set(Op::Mad, temp(8), &[temp(8), temp(7), temp(9)]);
            v.set(Op::Mad, temp(3), &[temp(8), temp(6), temp(3)]);
            if s.specular_enable {
                let light_specular = v.constant(light.specular);
                v.set(Op::Add, temp(8), &[temp(5), eye]);
                v.set(Op::Nrm, temp(8), &[temp(8)]);
                v.set(Op::Dp3, temp(8), &[temp(2), temp(8)]);
                v.set(Op::Max, temp(8), &[temp(8), zero]);
                v.set(Op::Pow, temp(8), &[temp(8), power]);
                v.set(Op::Slt, temp(9), &[zero, temp(7)]);
                v.set(Op::Mul, temp(8), &[temp(8), temp(9)]);
                v.set(Op::Mul, temp(8), &[temp(8), temp(6)]);
                v.set(Op::Mul, temp(9), &[light_specular, specular_mat]);
                v.set(Op::Mad, temp(4), &[temp(8), temp(9), temp(4)]);
            }
        }
        v.write(Op::Mov, out(1), 7, true, &[temp(3)]);
        v.write(Op::Mov, out(1), 8, true, &[diffuse_mat]);
        v.write(Op::Mov, out(2), 7, true, &[temp(4)]);
        v.write(Op::Mov, out(2), 8, false, &[zero]);
    } else {
        v.set(Op::Mov, out(1), &[lookup(Usage::Color, 0).unwrap_or(one)]);
        v.set(Op::Mov, out(2), &[lookup(Usage::Color, 1).unwrap_or(zero)]);
    }
    let mut p = Builder::new(ShaderStage::Pixel);
    p.declare(src_input(0), Usage::Color, 0);
    p.declare(src_input(1), Usage::Color, 1);
    let one = p.constant([1.; 4]);
    let two = p.constant([2.; 4]);
    let factor = p.constant(s.texture_factor);
    p.set(Op::Mov, temp(0), &[src_input(0)]);
    for (index, stage) in s.stages.iter().enumerate() {
        if stage.color_op == TextureOp::Disable {
            break;
        }
        let n = index as u16;
        let has_texture = match stage.color_op {
            TextureOp::SelectArg1 => stage.color_arg1 == TextureArg::Texture,
            TextureOp::SelectArg2 => stage.color_arg2 == TextureArg::Texture,
            _ => stage.color_arg1 == TextureArg::Texture || stage.color_arg2 == TextureArg::Texture,
        } || match stage.alpha_op {
            TextureOp::Disable => false,
            TextureOp::SelectArg1 => stage.alpha_arg1 == TextureArg::Texture,
            TextureOp::SelectArg2 => stage.alpha_arg2 == TextureArg::Texture,
            _ => stage.alpha_arg1 == TextureArg::Texture || stage.alpha_arg2 == TextureArg::Texture,
        };
        if has_texture {
            if stage.texcoord >= 4 {
                return Err(error("invalid FFP texture coordinate"));
            }
            let tex = lookup(Usage::TexCoord, stage.texcoord as u8)
                .ok_or_else(|| error("missing texture coordinate"))?;
            v.declare(out(3 + n), Usage::TexCoord, n as u8);
            v.set(Op::Mov, out(3 + n), &[tex]);
            p.declare(src_input(2 + n), Usage::TexCoord, n as u8);
            let sampler = r(RegisterKind::Sampler, n);
            p.declare(sampler, Usage::Sampler2D, 0);
            p.set(Op::Texld, temp(1), &[src_input(2 + n), sampler]);
        }
        p.set(Op::Mov, temp(2), &[temp(0)]);
        let argument = |a| arg(a, src_input(0), temp(0), temp(1), factor);
        operation(
            &mut p,
            stage.color_op,
            temp(2),
            7,
            [argument(stage.color_arg1), argument(stage.color_arg2)],
            [two, one],
        );
        operation(
            &mut p,
            stage.alpha_op,
            temp(2),
            8,
            [argument(stage.alpha_arg1), argument(stage.alpha_arg2)],
            [two, one],
        );
        p.set(Op::Mov, temp(0), &[temp(2)]);
    }
    if s.specular_enable {
        p.write(Op::Add, temp(0), 7, true, &[temp(0), src_input(1)]);
    }
    if let Some(fog) = s.fog {
        if !fog.start.is_finite() || !fog.end.is_finite() || fog.end <= fog.start {
            return Err(error("invalid fog range"));
        }
        let end = v.constant([fog.end; 4]);
        let reciprocal = v.constant([1. / (fog.end - fog.start); 4]);
        v.declare(out(7), Usage::Fog, 0);
        let fog_depth = if pretransformed {
            scalar(src_input(0), 2)
        } else {
            scalar(temp(0), 2)
        };
        v.set(Op::Sub, temp(9), &[end, fog_depth]);
        v.write(Op::Mul, out(7), 15, true, &[temp(9), reciprocal]);
        p.declare(src_input(6), Usage::Fog, 0);
        let color = p.constant(fog.color);
        p.write(
            Op::Lrp,
            temp(0),
            7,
            false,
            &[scalar(src_input(6), 0), temp(0), color],
        );
    }
    p.set(Op::Mov, r(RegisterKind::ColorOut, 0), &[temp(0)]);
    let (vs, vc) = v.finish();
    let (ps, pc) = p.finish();
    Ok((vs, vc, ps, pc))
}
