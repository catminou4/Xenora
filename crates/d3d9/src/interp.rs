// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded scalar and 2-by-2 quad execution of decoded Direct3D instructions.
use crate::Error;
use crate::bytecode::*;

pub type Vec4 = [f32; 4];
#[derive(Clone, Copy, Debug, Default)]
pub struct Inputs {
    pub inputs: [Vec4; 16],
    pub texcoords: [Vec4; 8],
    pub misc: [Vec4; 2],
}
#[derive(Clone, Debug)]
pub struct Constants {
    pub float: Vec<Vec4>,
    pub int: [[i32; 4]; 16],
    pub boolean: [bool; 16],
}
impl Default for Constants {
    fn default() -> Self {
        Self {
            float: vec![[0.; 4]; 256],
            int: [[0; 4]; 16],
            boolean: [false; 16],
        }
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct Outputs {
    pub registers: [Vec4; 12],
    pub position: Vec4,
    pub colors: [Vec4; 4],
    pub depth: Option<f32>,
    pub discarded: bool,
}
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub sampler: usize,
    pub coords: Vec4,
    pub lod: Option<f32>,
    pub bias: f32,
    pub gradients: Option<[Vec4; 2]>,
}
#[derive(Clone)]
struct Lane {
    input: Inputs,
    input_limit: u16,
    const_limit: u16,
    temp: [Vec4; 32],
    addr: [Vec4; 8],
    raster: [Vec4; 3],
    attr: [Vec4; 2],
    out: Outputs,
    constants: Constants,
    loop_value: Vec4,
    predicate: Vec4,
}
impl Lane {
    fn new(input: Inputs, c: &Constants, shader: &Shader) -> Self {
        Self {
            input,
            input_limit: profile_limit(shader, RegisterKind::Input),
            const_limit: profile_limit(shader, RegisterKind::Const),
            temp: [[0.; 4]; 32],
            addr: input.texcoords,
            raster: [[0.; 4]; 3],
            attr: [[0.; 4]; 2],
            out: Outputs::default(),
            constants: c.clone(),
            loop_value: [0.; 4],
            predicate: [0.; 4],
        }
    }
    fn read(&self, r: Register) -> Option<Vec4> {
        let n = r.index as usize;
        match r.kind {
            RegisterKind::Temp => self.temp.get(n).copied(),
            RegisterKind::Input => self.input.inputs.get(n).copied(),
            RegisterKind::Const => self.constants.float.get(n).copied(),
            RegisterKind::Addr => self.addr.get(n).copied(),
            RegisterKind::RasterOut => self.raster.get(n).copied(),
            RegisterKind::AttrOut => self.attr.get(n).copied(),
            RegisterKind::Output => self.out.registers.get(n).copied(),
            RegisterKind::ColorOut => self.out.colors.get(n).copied(),
            RegisterKind::DepthOut => self.out.depth.map(|d| [d; 4]),
            RegisterKind::ConstInt => self.constants.int.get(n).map(|v| v.map(|x| x as f32)),
            RegisterKind::ConstBool => self
                .constants
                .boolean
                .get(n)
                .map(|v| [u8::from(*v) as f32; 4]),
            RegisterKind::Loop => Some(self.loop_value),
            RegisterKind::Predicate => Some(self.predicate),
            RegisterKind::Misc => self.input.misc.get(n).copied(),
            RegisterKind::Sampler => None,
        }
    }
    fn source(&self, s: Source, i: &Instruction) -> Result<Vec4, Error> {
        let mut r = s.register;
        if let Some(rel) = s.relative {
            let value = self
                .read(rel.register)
                .and_then(|v| v.get(rel.component as usize).copied())
                .ok_or_else(|| error(i, "bad relative source"))?;
            if !value.is_finite() || value.abs() > 65535. {
                return Err(error(i, "relative index outside range"));
            }
            r.index = u16::try_from(i32::from(r.index) + value as i32)
                .map_err(|_| error(i, "relative index outside range"))?;
            let limit = if r.kind == RegisterKind::Input {
                self.input_limit
            } else {
                self.const_limit
            };
            if r.index >= limit {
                return Err(error(i, "relative index outside profile range"));
            }
        }
        let v = self
            .read(r)
            .ok_or_else(|| error(i, "invalid source register"))?;
        if s.swizzle.iter().any(|c| *c > 3) {
            return Err(error(i, "invalid swizzle"));
        }
        let v = s.swizzle.map(|c| v[c as usize]);
        Ok(v.map(|x| match s.modifier {
            Modifier::None => x,
            Modifier::Neg => -x,
            Modifier::Bias => x - 0.5,
            Modifier::BiasNeg => 0.5 - x,
            Modifier::Sign => 2. * x - 1.,
            Modifier::SignNeg => 1. - 2. * x,
            Modifier::Complement => 1. - x,
            Modifier::X2 => 2. * x,
            Modifier::X2Neg => -2. * x,
            Modifier::Dz => x / v[2],
            Modifier::Dw => x / v[3],
            Modifier::Abs => x.abs(),
            Modifier::AbsNeg => -x.abs(),
            Modifier::Not => u8::from(x == 0.) as f32,
        }))
    }
    fn write(&mut self, d: Dest, v: Vec4, i: &Instruction) -> Result<(), Error> {
        let n = d.register.index as usize;
        if d.register.kind == RegisterKind::DepthOut {
            self.out.depth = Some(v[0]);
            return Ok(());
        }
        let target = match d.register.kind {
            RegisterKind::Temp => self.temp.get_mut(n),
            RegisterKind::Addr => self.addr.get_mut(n),
            RegisterKind::RasterOut => self.raster.get_mut(n),
            RegisterKind::AttrOut => self.attr.get_mut(n),
            RegisterKind::Output => self.out.registers.get_mut(n),
            RegisterKind::ColorOut => self.out.colors.get_mut(n),
            RegisterKind::Predicate => Some(&mut self.predicate),
            _ => None,
        }
        .ok_or_else(|| error(i, "invalid destination register"))?;
        for c in 0..4 {
            if d.mask & (1 << c) != 0 {
                let x = v[c] * 2f32.powi(d.shift as i32);
                target[c] = if d.saturate { x.clamp(0., 1.) } else { x };
            }
        }
        Ok(())
    }
}
fn error(i: &Instruction, m: &str) -> Error {
    Error::new(i.offset, m)
}
fn compare(c: Comparison, a: f32, b: f32) -> bool {
    match c {
        Comparison::Gt => a > b,
        Comparison::Eq => a == b,
        Comparison::Ge => a >= b,
        Comparison::Lt => a < b,
        Comparison::Ne => a != b,
        Comparison::Le => a <= b,
    }
}
fn dot(a: Vec4, b: Vec4, n: usize) -> f32 {
    a.iter().zip(b).take(n).map(|(x, y)| x * y).sum()
}
fn map(f: impl Fn(usize) -> f32) -> Vec4 {
    std::array::from_fn(f)
}
fn truth(v: f32) -> bool {
    v != 0.
}
fn arithmetic(i: &Instruction, s: &[Vec4], lane: &Lane) -> Result<Vec4, Error> {
    use Op::*;
    let a = s.first().copied().unwrap_or_default();
    let b = s.get(1).copied().unwrap_or_default();
    let c = s.get(2).copied().unwrap_or_default();
    let value = match i.op {
        Mov => a,
        Add => map(|j| a[j] + b[j]),
        Sub => map(|j| a[j] - b[j]),
        Mul => map(|j| a[j] * b[j]),
        Mad => map(|j| a[j] * b[j] + c[j]),
        Rcp => [a[0].recip(); 4],
        Rsq => [a[0].abs().sqrt().recip(); 4],
        Dp3 => [dot(a, b, 3); 4],
        Dp4 => [dot(a, b, 4); 4],
        Dp2add => [dot(a, b, 2) + c[0]; 4],
        Min => map(|j| a[j].min(b[j])),
        Max => map(|j| a[j].max(b[j])),
        Slt => map(|j| u8::from(a[j] < b[j]) as f32),
        Sge => map(|j| u8::from(a[j] >= b[j]) as f32),
        Exp => [a[0].exp2(); 4],
        Log => [a[0].abs().log2(); 4],
        Pow => [a[0].abs().powf(b[0]); 4],
        Frc => a.map(|x| x - x.floor()),
        Lrp => map(|j| a[j] * b[j] + (1. - a[j]) * c[j]),
        Crs => [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
            1.,
        ],
        Nrm => a.map(|x| x / dot(a, a, 3).sqrt()),
        Sincos => [a[0].cos(), a[0].sin(), 0., 0.],
        Lit => [
            1.,
            a[0].max(0.),
            if a[0] > 0. {
                a[1].max(0.).powf(a[3].clamp(-128., 128.))
            } else {
                0.
            },
            1.,
        ],
        Dst => [1., a[1] * b[1], a[2], b[3]],
        Cmp => map(|j| if a[j] >= 0. { b[j] } else { c[j] }),
        Abs => a.map(f32::abs),
        Sgn => a.map(|x| {
            if x > 0. {
                1.
            } else if x < 0. {
                -1.
            } else {
                0.
            }
        }),
        Mova => a.map(f32::round_ties_even),
        Setp => {
            map(|j| u8::from(compare(i.comparison.unwrap_or(Comparison::Eq), a[j], b[j])) as f32)
        }
        M4x4 | M4x3 | M3x4 | M3x3 | M3x2 => {
            let (n, m) = match i.op {
                M4x4 => (4, 4),
                M4x3 => (4, 3),
                M3x4 => (3, 4),
                M3x3 => (3, 3),
                _ => (3, 2),
            };
            let mut result = [0.; 4];
            let mut row = *i
                .src
                .get(1)
                .ok_or_else(|| error(i, "matrix source missing"))?;
            for item in result.iter_mut().take(m) {
                *item = dot(a, lane.source(row, i)?, n);
                row.register.index = row
                    .register
                    .index
                    .checked_add(1)
                    .ok_or_else(|| error(i, "matrix index overflow"))?;
            }
            result
        }
        _ => return Err(error(i, "non-arithmetic opcode")),
    };
    Ok(value)
}
fn matching(program: &[Instruction], start: usize, alternative: bool) -> Result<usize, Error> {
    let mut depth = 0;
    for (idx, i) in program.iter().enumerate().skip(start + 1) {
        match i.op {
            Op::If | Op::Ifc | Op::Rep | Op::Loop => depth += 1,
            Op::Endif | Op::Endloop | Op::Endrep => {
                if depth == 0 {
                    return Ok(idx);
                }
                depth -= 1;
            }
            Op::Else if depth == 0 && alternative => return Ok(idx),
            _ => {}
        }
    }
    Err(error(&program[start], "missing matching flow endpoint"))
}
#[derive(Clone, Copy)]
struct LoopFrame {
    start: usize,
    end: usize,
    count: u32,
    step: i32,
    previous: Vec4,
}
/// Execute lanes together at each instruction, with independent bounded control flow.
/// Quad lane ordering is top-left, top-right, bottom-left, bottom-right.
pub fn run_quad(
    shader: &Shader,
    inputs: &[Inputs; 4],
    constants: &Constants,
    sampler: impl Fn(Sample) -> Vec4,
) -> Result<[Outputs; 4], Error> {
    validate(shader)?;
    if constants.float.len() > 256 {
        return Err(Error::new(0, "too many constants"));
    }
    let mut lanes = inputs.map(|input| Lane::new(input, constants, shader));
    for lane in &mut lanes {
        lane.constants.float.resize(256, [0.; 4]);
    }
    let program = &shader.instructions;
    let mut pc = [0; 4];
    let mut loops: [Vec<LoopFrame>; 4] = std::array::from_fn(|_| Vec::new());
    for _ in 0..65536 {
        let Some(next) = pc.iter().copied().filter(|p| *p < program.len()).min() else {
            return Ok(lanes.map(|mut lane| {
                if shader.stage == Stage::Vertex {
                    if shader.major < 3 {
                        lane.out.position = lane.raster[0];
                        lane.out.colors[..2].copy_from_slice(&lane.attr);
                    } else {
                        for d in &shader.declarations {
                            if d.register.kind != RegisterKind::Output {
                                continue;
                            }
                            let Some(v) =
                                lane.out.registers.get(d.register.index as usize).copied()
                            else {
                                continue;
                            };
                            match d.usage {
                                Usage::Position | Usage::PositionT => lane.out.position = v,
                                Usage::Color if d.index < 4 => {
                                    lane.out.colors[d.index as usize] = v
                                }
                                _ => {}
                            }
                        }
                    }
                } else if shader.major == 1 {
                    lane.out.colors[0] = lane.temp[0];
                }
                lane.out
            }));
        };
        let i = &program[next];
        let derivative = if matches!(
            i.op,
            Op::Dsx | Op::Dsy | Op::Texld | Op::Texldp | Op::Texldb
        ) {
            if pc.iter().any(|p| *p != next) {
                return Err(error(i, "derivative under divergent flow"));
            }
            let s = *i
                .src
                .first()
                .ok_or_else(|| error(i, "missing derivative source"))?;
            let mut values = [
                lanes[0].source(s, i)?,
                lanes[1].source(s, i)?,
                lanes[2].source(s, i)?,
                lanes[3].source(s, i)?,
            ];
            if i.op == Op::Texldp {
                for v in &mut values {
                    let w = v[3];
                    *v = v.map(|x| x / w);
                }
            }
            Some(values)
        } else {
            None
        };
        for n in 0..4 {
            if pc[n] != next {
                continue;
            }
            pc[n] += 1;
            let lane = &mut lanes[n];
            if let Some(p) = i.predicate
                && !truth(lane.source(p, i)?[0])
            {
                continue;
            }
            let src = i
                .src
                .iter()
                .filter(|s| s.register.kind != RegisterKind::Sampler)
                .map(|s| lane.source(*s, i))
                .collect::<Result<Vec<_>, _>>()?;
            let a = src.first().copied().unwrap_or_default();
            let b = src.get(1).copied().unwrap_or_default();
            let cmp = || compare(i.comparison.unwrap_or(Comparison::Eq), a[0], b[0]);
            match i.op {
                Op::Nop | Op::Endif => {}
                Op::If | Op::Ifc => {
                    if if i.op == Op::If { !truth(a[0]) } else { !cmp() } {
                        pc[n] = matching(program, next, true)? + 1;
                    }
                }
                Op::Else => pc[n] = matching(program, next, false)? + 1,
                Op::Rep | Op::Loop => {
                    let val = if i.op == Op::Loop { b } else { a };
                    if !val[0].is_finite() || !(0.0..=255.).contains(&val[0]) {
                        return Err(error(i, "loop count outside bounded profile"));
                    }
                    let end = matching(program, next, false)?;
                    if val[0] < 1. {
                        pc[n] = end + 1;
                    } else {
                        loops[n].push(LoopFrame {
                            start: next + 1,
                            end,
                            count: val[0] as u32,
                            step: if i.op == Op::Loop { val[2] as i32 } else { 0 },
                            previous: lane.loop_value,
                        });
                        if i.op == Op::Loop {
                            lane.loop_value = [val[1]; 4];
                        }
                    }
                }
                Op::Endloop | Op::Endrep => {
                    let frame = loops[n]
                        .last_mut()
                        .ok_or_else(|| error(i, "loop frame absent"))?;
                    frame.count -= 1;
                    if frame.count == 0 {
                        lane.loop_value = frame.previous;
                        loops[n].pop();
                    } else {
                        pc[n] = frame.start;
                        lane.loop_value = lane.loop_value.map(|v| v + frame.step as f32);
                    }
                }
                Op::Break | Op::Breakc | Op::Breakp => {
                    if i.op == Op::Break
                        || (i.op == Op::Breakc && cmp())
                        || (i.op == Op::Breakp && truth(a[0]))
                    {
                        let frame = loops[n]
                            .pop()
                            .ok_or_else(|| error(i, "break frame absent"))?;
                        pc[n] = frame.end + 1;
                        lane.loop_value = frame.previous;
                    }
                }
                Op::Def | Op::DefI | Op::DefB => {
                    let d = i
                        .dst
                        .ok_or_else(|| error(i, "missing constant destination"))?;
                    let idx = d.register.index as usize;
                    let words = i.literal.as_slice();
                    match (i.op, d.register.kind, words) {
                        (Op::Def, RegisterKind::Const, [x, y, z, w]) if idx < 256 => {
                            lane.constants.float[idx] = [*x, *y, *z, *w].map(f32::from_bits)
                        }
                        (Op::DefI, RegisterKind::ConstInt, [x, y, z, w]) if idx < 16 => {
                            lane.constants.int[idx] = [*x, *y, *z, *w].map(|x| x as i32)
                        }
                        (Op::DefB, RegisterKind::ConstBool, [x]) if idx < 16 => {
                            lane.constants.boolean[idx] = *x != 0
                        }
                        _ => return Err(error(i, "invalid constant definition")),
                    }
                }
                Op::Texkill => {
                    let d = i.dst.ok_or_else(|| error(i, "missing kill register"))?;
                    let v = lane
                        .read(d.register)
                        .ok_or_else(|| error(i, "invalid kill register"))?;
                    lane.out.discarded |= v[..3].iter().any(|x| *x < 0.);
                }
                _ => {
                    let value = if matches!(i.op, Op::Dsx | Op::Dsy) {
                        let v = derivative.ok_or_else(|| error(i, "missing derivative"))?;
                        let (left, right) = if i.op == Op::Dsx {
                            (n & 2, (n & 2) + 1)
                        } else {
                            (n & 1, (n & 1) + 2)
                        };
                        map(|j| v[right][j] - v[left][j])
                    } else if matches!(
                        i.op,
                        Op::Texld | Op::Texldl | Op::Texldp | Op::Texldb | Op::Texldd
                    ) {
                        let sampler_index = i
                            .src
                            .get(1)
                            .filter(|s| s.register.kind == RegisterKind::Sampler)
                            .ok_or_else(|| error(i, "missing sampler"))?
                            .register
                            .index as usize;
                        let coords = if i.op == Op::Texldp {
                            a.map(|v| v / a[3])
                        } else {
                            a
                        };
                        let gradients = if i.op == Op::Texldd {
                            Some([
                                b,
                                *src.get(2)
                                    .ok_or_else(|| error(i, "missing sampling gradient"))?,
                            ])
                        } else if let Some(v) = derivative {
                            let left = n & 2;
                            let top = n & 1;
                            Some([
                                map(|j| v[left + 1][j] - v[left][j]),
                                map(|j| v[top + 2][j] - v[top][j]),
                            ])
                        } else {
                            None
                        };
                        sampler(Sample {
                            sampler: sampler_index,
                            coords,
                            lod: (i.op == Op::Texldl).then_some(a[3]),
                            bias: if i.op == Op::Texldb { a[3] } else { 0. },
                            gradients,
                        })
                    } else {
                        arithmetic(i, &src, lane)?
                    };
                    let dst = i.dst.ok_or_else(|| error(i, "missing destination"))?;
                    let value = if shader.stage == Stage::Vertex
                        && shader.major == 1
                        && i.op == Op::Mov
                        && dst.register.kind == RegisterKind::Addr
                    {
                        value.map(f32::floor)
                    } else {
                        value
                    };
                    lane.write(dst, value, i)?;
                }
            }
        }
    }
    Err(Error::new(0, "instruction execution budget exceeded"))
}
