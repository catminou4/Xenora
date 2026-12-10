// SPDX-License-Identifier: GPL-3.0-or-later
//! Original decoder of the public Direct3D shader token format.
//! https://learn.microsoft.com/en-us/windows-hardware/drivers/display/shader-code-format
//! https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx9-graphics-reference-asm-vs-registers-vs-3-0
//! https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx9-graphics-reference-asm-ps-registers-ps-3-0
use crate::Error;

pub const MAX_WORDS: usize = 65536;
pub const MAX_INSTRUCTIONS: usize = 4096;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Pixel,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegisterKind {
    Temp,
    Input,
    Const,
    Addr,
    RasterOut,
    AttrOut,
    Output,
    ColorOut,
    DepthOut,
    Sampler,
    ConstInt,
    ConstBool,
    Loop,
    Predicate,
    Misc,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Register {
    pub kind: RegisterKind,
    pub index: u16,
}
impl Register {
    pub const fn new(kind: RegisterKind, index: u16) -> Self {
        Self { kind, index }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifier {
    None,
    Neg,
    Bias,
    BiasNeg,
    Sign,
    SignNeg,
    Complement,
    X2,
    X2Neg,
    Dz,
    Dw,
    Abs,
    AbsNeg,
    Not,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Relative {
    pub register: Register,
    pub component: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    pub register: Register,
    pub swizzle: [u8; 4],
    pub modifier: Modifier,
    pub relative: Option<Relative>,
}
impl Source {
    pub fn new(register: Register) -> Self {
        Self {
            register,
            swizzle: [0, 1, 2, 3],
            modifier: Modifier::None,
            relative: None,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dest {
    pub register: Register,
    pub mask: u8,
    pub saturate: bool,
    pub shift: i8,
}
impl Dest {
    pub fn new(register: Register) -> Self {
        Self {
            register,
            mask: 15,
            saturate: false,
            shift: 0,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comparison {
    Gt,
    Eq,
    Ge,
    Lt,
    Ne,
    Le,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Usage {
    Position,
    BlendWeight,
    BlendIndices,
    Normal,
    PointSize,
    TexCoord,
    Tangent,
    Binormal,
    TessFactor,
    PositionT,
    Color,
    Fog,
    Depth,
    Sample,
    Sampler2D,
    SamplerCube,
    SamplerVolume,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Declaration {
    pub register: Register,
    pub usage: Usage,
    pub index: u8,
}
/// D3DXPARAMETER_CLASS values in public constant-table metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterClass {
    Scalar,
    Vector,
    MatrixRows,
    MatrixColumns,
    Object,
    Struct,
}
/// D3DXPARAMETER_TYPE values. Object metadata does not imply object execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParameterType {
    Void,
    Bool,
    Int,
    Float,
    String,
    Texture,
    Texture1D,
    Texture2D,
    Texture3D,
    TextureCube,
    Sampler,
    Sampler1D,
    Sampler2D,
    Sampler3D,
    SamplerCube,
    PixelShader,
    VertexShader,
    PixelFragment,
    VertexFragment,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructMemberInfo {
    pub name: String,
    pub type_info: TypeInfo,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeInfo {
    pub class: ParameterClass,
    pub parameter_type: ParameterType,
    pub rows: u16,
    pub columns: u16,
    pub elements: u16,
    pub members: Vec<StructMemberInfo>,
}
impl TypeInfo {
    fn numeric(&self) -> bool {
        match self.class {
            ParameterClass::Struct => self.members.iter().all(|m| m.type_info.numeric()),
            ParameterClass::Object => false,
            _ => matches!(
                self.parameter_type,
                ParameterType::Bool | ParameterType::Int | ParameterType::Float
            ),
        }
    }
    fn sampler(&self) -> bool {
        self.class == ParameterClass::Object
            && matches!(
                self.parameter_type,
                ParameterType::Sampler
                    | ParameterType::Sampler1D
                    | ParameterType::Sampler2D
                    | ParameterType::Sampler3D
                    | ParameterType::SamplerCube
            )
    }
    fn heap_bytes(&self) -> usize {
        self.members.capacity() * std::mem::size_of::<StructMemberInfo>()
            + self
                .members
                .iter()
                .map(|member| member.name.capacity() + member.type_info.heap_bytes())
                .sum::<usize>()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstantInfo {
    pub name: String,
    pub register_set: u16,
    pub register_index: u16,
    pub register_count: u16,
    pub type_info: TypeInfo,
    /// Raw register-sized numeric default words, when present. Metadata is not
    /// applied implicitly to shader execution (D3DX SetDefaults is separate).
    pub default_words: Option<Vec<u32>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Nop,
    Mov,
    Add,
    Sub,
    Mad,
    Mul,
    Rcp,
    Rsq,
    Dp3,
    Dp4,
    Min,
    Max,
    Slt,
    Sge,
    Exp,
    Log,
    Lit,
    Dst,
    Lrp,
    Frc,
    M4x4,
    M4x3,
    M3x4,
    M3x3,
    M3x2,
    Pow,
    Crs,
    Sgn,
    Abs,
    Nrm,
    Sincos,
    Mova,
    Def,
    DefI,
    DefB,
    Dsx,
    Dsy,
    Texld,
    Texldl,
    Texldp,
    Texldb,
    Texldd,
    Texkill,
    Cmp,
    Dp2add,
    If,
    Ifc,
    Else,
    Endif,
    Rep,
    Endrep,
    Loop,
    Endloop,
    Break,
    Breakc,
    Breakp,
    Setp,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instruction {
    pub op: Op,
    pub dst: Option<Dest>,
    pub src: Vec<Source>,
    pub literal: Vec<u32>,
    pub comparison: Option<Comparison>,
    pub predicate: Option<Source>,
    pub offset: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shader {
    pub stage: Stage,
    pub major: u8,
    pub minor: u8,
    pub instructions: Vec<Instruction>,
    pub declarations: Vec<Declaration>,
    pub constants: Vec<ConstantInfo>,
}
impl Shader {
    /// Heap allocation retained by the expanded CTAB metadata.
    pub fn constant_metadata_bytes(&self) -> usize {
        self.constants.capacity() * std::mem::size_of::<ConstantInfo>()
            + self
                .constants
                .iter()
                .map(|c| {
                    c.name.capacity()
                        + c.type_info.heap_bytes()
                        + c.default_words.as_ref().map_or(0, |w| w.capacity() * 4)
                })
                .sum::<usize>()
    }
}
fn err(offset: usize, message: &str) -> Error {
    Error::new(offset, message)
}
fn register(token: u32, offset: usize) -> Result<Register, Error> {
    if token & 0x80000000 == 0 || token & 0xc000 != 0 {
        return Err(err(offset, "missing parameter marker"));
    }
    let kind = match ((token >> 28) & 7) | ((token >> 8) & 24) {
        0 => RegisterKind::Temp,
        1 => RegisterKind::Input,
        2 => RegisterKind::Const,
        3 => RegisterKind::Addr,
        4 => RegisterKind::RasterOut,
        5 => RegisterKind::AttrOut,
        6 => RegisterKind::Output,
        7 => RegisterKind::ConstInt,
        8 => RegisterKind::ColorOut,
        9 => RegisterKind::DepthOut,
        10 => RegisterKind::Sampler,
        14 => RegisterKind::ConstBool,
        15 => RegisterKind::Loop,
        17 => RegisterKind::Misc,
        19 => RegisterKind::Predicate,
        _ => return Err(err(offset, "unsupported register type")),
    };
    let index = (token & 2047) as u16;
    let limit = register_limit(kind);
    if index >= limit {
        return Err(err(offset, "register index out of bounds"));
    }
    Ok(Register { kind, index })
}
fn register_limit(kind: RegisterKind) -> u16 {
    match kind {
        RegisterKind::Temp => 32,
        RegisterKind::Input => 16,
        RegisterKind::Const => 256,
        RegisterKind::Addr => 8,
        RegisterKind::RasterOut => 3,
        RegisterKind::AttrOut => 2,
        RegisterKind::Output => 12,
        RegisterKind::ColorOut => 4,
        RegisterKind::DepthOut | RegisterKind::Loop | RegisterKind::Predicate => 1,
        RegisterKind::Misc => 2,
        RegisterKind::Sampler | RegisterKind::ConstInt | RegisterKind::ConstBool => 16,
    }
}
fn source(token: u32, offset: usize) -> Result<Source, Error> {
    let modifier = match (token >> 24) & 15 {
        0 => Modifier::None,
        1 => Modifier::Neg,
        2 => Modifier::Bias,
        3 => Modifier::BiasNeg,
        4 => Modifier::Sign,
        5 => Modifier::SignNeg,
        6 => Modifier::Complement,
        7 => Modifier::X2,
        8 => Modifier::X2Neg,
        9 => Modifier::Dz,
        10 => Modifier::Dw,
        11 => Modifier::Abs,
        12 => Modifier::AbsNeg,
        13 => Modifier::Not,
        _ => return Err(err(offset, "invalid source modifier")),
    };
    let swizzle = std::array::from_fn(|i| ((token >> (16 + 2 * i)) & 3) as u8);
    Ok(Source {
        register: register(token, offset)?,
        swizzle,
        modifier,
        relative: None,
    })
}
fn dest(token: u32, offset: usize) -> Result<Dest, Error> {
    let register = register(token, offset)?;
    let mask = ((token >> 16) & 15) as u8;
    let modifier = (token >> 20) & 15;
    let shift = ((token >> 24) & 15) as i8;
    if token & 0x2000 != 0 {
        return Err(err(
            offset,
            "relative destination addressing is unsupported",
        ));
    }
    if mask == 0 || modifier & !1 != 0 || (shift > 3 && shift < 13) {
        return Err(err(offset, "unsupported destination parameter"));
    }
    Ok(Dest {
        register,
        mask,
        saturate: modifier & 1 != 0,
        shift: if shift >= 13 { shift - 16 } else { shift },
    })
}
fn signature(code: u16, major: u8, stage: Stage, controls: u8) -> Option<(Op, bool, usize, usize)> {
    use Op::*;
    let (op, d, s, l) = match code {
        0 => (Nop, false, 0, 0),
        1 => (Mov, true, 1, 0),
        2 => (Add, true, 2, 0),
        3 => (Sub, true, 2, 0),
        4 => (Mad, true, 3, 0),
        5 => (Mul, true, 2, 0),
        6 => (Rcp, true, 1, 0),
        7 => (Rsq, true, 1, 0),
        8 => (Dp3, true, 2, 0),
        9 => (Dp4, true, 2, 0),
        10 => (Min, true, 2, 0),
        11 => (Max, true, 2, 0),
        12 => (Slt, true, 2, 0),
        13 => (Sge, true, 2, 0),
        14 => (Exp, true, 1, 0),
        15 => (Log, true, 1, 0),
        16 => (Lit, true, 1, 0),
        17 => (Dst, true, 2, 0),
        18 => (Lrp, true, 3, 0),
        19 => (Frc, true, 1, 0),
        20 => (M4x4, true, 2, 0),
        21 => (M4x3, true, 2, 0),
        22 => (M3x4, true, 2, 0),
        23 => (M3x3, true, 2, 0),
        24 => (M3x2, true, 2, 0),
        27 => (Loop, false, 2, 0),
        29 => (Endloop, false, 0, 0),
        32 => (Pow, true, 2, 0),
        33 => (Crs, true, 2, 0),
        34 => (Sgn, true, 3, 0),
        35 => (Abs, true, 1, 0),
        36 => (Nrm, true, 1, 0),
        37 => (Sincos, true, if major == 2 { 3 } else { 1 }, 0),
        38 => (Rep, false, 1, 0),
        39 => (Endrep, false, 0, 0),
        40 => (If, false, 1, 0),
        41 => (Ifc, false, 2, 0),
        42 => (Else, false, 0, 0),
        43 => (Endif, false, 0, 0),
        44 => (Break, false, 0, 0),
        45 => (Breakc, false, 2, 0),
        46 => (Mova, true, 1, 0),
        47 => (DefB, true, 0, 1),
        48 => (DefI, true, 0, 4),
        65 => (Texkill, true, 0, 0),
        66 => {
            if stage != Stage::Pixel || major < 2 {
                return None;
            }
            (
                match controls {
                    0 => Texld,
                    1 => Texldp,
                    2 => Texldb,
                    _ => return None,
                },
                true,
                2,
                0,
            )
        }
        81 => (Def, true, 0, 4),
        88 => (Cmp, true, 3, 0),
        90 => (Dp2add, true, 3, 0),
        91 => (Dsx, true, 1, 0),
        92 => (Dsy, true, 1, 0),
        93 => (Texldd, true, 4, 0),
        94 => (Setp, true, 2, 0),
        95 => (Texldl, true, 2, 0),
        96 => (Breakp, false, 1, 0),
        _ => return None,
    };
    Some((op, d, s, l))
}
fn declaration(usage: u32, token: u32, offset: usize) -> Result<Declaration, Error> {
    let register = register(token, offset)?;
    if usage & 0x80000000 == 0
        || token & 0xf0000 == 0
        || token & 0x2000 != 0
        || token & 0xff00000 != 0
    {
        return Err(err(offset, "unsupported declaration modifier"));
    }
    let index = ((usage >> 16) & 15) as u8;
    let usage = if register.kind == RegisterKind::Sampler {
        match (usage >> 27) & 15 {
            2 => Usage::Sampler2D,
            3 => Usage::SamplerCube,
            4 => Usage::SamplerVolume,
            _ => return Err(err(offset, "unknown sampler dimension")),
        }
    } else {
        match usage & 15 {
            0 => Usage::Position,
            1 => Usage::BlendWeight,
            2 => Usage::BlendIndices,
            3 => Usage::Normal,
            4 => Usage::PointSize,
            5 => Usage::TexCoord,
            6 => Usage::Tangent,
            7 => Usage::Binormal,
            8 => Usage::TessFactor,
            9 => Usage::PositionT,
            10 => Usage::Color,
            11 => Usage::Fog,
            12 => Usage::Depth,
            13 => Usage::Sample,
            _ => return Err(err(offset, "unknown usage")),
        }
    };
    Ok(Declaration {
        register,
        usage,
        index,
    })
}
// Microsoft's public D3DXSHADER_CONSTANTTABLE, CONSTANTINFO, TYPEINFO and
// STRUCTMEMBERINFO descriptions define the widths and table-relative offsets.
// https://learn.microsoft.com/en-us/windows/win32/direct3d9/d3dxshader-constanttable
// https://learn.microsoft.com/en-us/windows/win32/direct3d9/d3dxshader-constantinfo
// https://learn.microsoft.com/en-us/windows/win32/direct3d9/d3dxshader-typeinfo
// https://learn.microsoft.com/en-us/windows/win32/direct3d9/d3dxshader-structmemberinfo
const MAX_CTAB_CONSTANTS: usize = 512;
const MAX_CTAB_NODES: usize = 1024;
const MAX_CTAB_DEPTH: usize = 16;
const MAX_CTAB_STRING: usize = 1024;
const MAX_CTAB_PAYLOAD: usize = 256 * 1024;
#[derive(Clone, Copy, PartialEq, Eq)]
enum RegionKind {
    Header,
    Constants,
    Type,
    Members,
    String,
    Default,
}
struct CtabReader<'a> {
    bytes: &'a [u8],
    offset: usize,
    regions: Vec<(std::ops::Range<usize>, RegionKind)>,
    path: Vec<usize>,
    nodes: usize,
    payload: usize,
}
impl CtabReader<'_> {
    fn error(&self, message: &str) -> Error {
        err(self.offset, message)
    }
    fn word(&self, p: usize) -> Result<u16, Error> {
        let bytes = self
            .bytes
            .get(
                p..p.checked_add(2)
                    .ok_or_else(|| self.error("CTAB offset overflow"))?,
            )
            .ok_or_else(|| self.error("truncated CTAB word"))?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }
    fn dword(&self, p: usize) -> Result<u32, Error> {
        let bytes = self
            .bytes
            .get(
                p..p.checked_add(4)
                    .ok_or_else(|| self.error("CTAB offset overflow"))?,
            )
            .ok_or_else(|| self.error("truncated CTAB dword"))?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
    fn claim(&mut self, start: usize, len: usize, kind: RegionKind) -> Result<(), Error> {
        let end = start
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| self.error("CTAB extent outside comment"))?;
        let region = start..end;
        for (previous, previous_kind) in &self.regions {
            if start >= previous.end || end <= previous.start {
                continue;
            }
            if *previous_kind == kind && (*previous == region || kind == RegionKind::String) {
                continue;
            }
            return Err(self.error("overlapping CTAB metadata regions"));
        }
        self.regions.push((region, kind));
        Ok(())
    }
    fn budget(&mut self, bytes: usize) -> Result<(), Error> {
        self.payload = self
            .payload
            .checked_add(bytes)
            .filter(|size| *size <= MAX_CTAB_PAYLOAD)
            .ok_or_else(|| self.error("expanded CTAB payload limit"))?;
        Ok(())
    }
    fn string(&mut self, p: usize) -> Result<String, Error> {
        if p < 28 {
            return Err(self.error("invalid CTAB string offset"));
        }
        let data = self
            .bytes
            .get(p..)
            .ok_or_else(|| self.error("CTAB string outside comment"))?;
        let len = data
            .iter()
            .take(MAX_CTAB_STRING + 1)
            .position(|b| *b == 0)
            .ok_or_else(|| self.error("unterminated or excessive CTAB string"))?;
        if len == 0 {
            return Err(self.error("empty CTAB string"));
        }
        self.claim(p, len + 1, RegionKind::String)?;
        self.budget(len)?;
        let name = std::str::from_utf8(&self.bytes[p..p + len])
            .map_err(|_| self.error("CTAB string is not UTF-8"))?;
        Ok(name.to_owned())
    }
    fn parse_type(&mut self, p: usize) -> Result<TypeInfo, Error> {
        if self.path.len() >= MAX_CTAB_DEPTH || self.nodes >= MAX_CTAB_NODES {
            return Err(self.error("CTAB type recursion or node limit"));
        }
        if self.path.contains(&p) {
            return Err(self.error("cyclic CTAB type"));
        }
        self.claim(p, 16, RegionKind::Type)?;
        self.nodes += 1;
        self.path.push(p);
        let class = match self.word(p)? {
            0 => ParameterClass::Scalar,
            1 => ParameterClass::Vector,
            2 => ParameterClass::MatrixRows,
            3 => ParameterClass::MatrixColumns,
            4 => ParameterClass::Object,
            5 => ParameterClass::Struct,
            _ => return Err(self.error("invalid CTAB parameter class")),
        };
        let parameter_type = match self.word(p + 2)? {
            0 => ParameterType::Void,
            1 => ParameterType::Bool,
            2 => ParameterType::Int,
            3 => ParameterType::Float,
            4 => ParameterType::String,
            5 => ParameterType::Texture,
            6 => ParameterType::Texture1D,
            7 => ParameterType::Texture2D,
            8 => ParameterType::Texture3D,
            9 => ParameterType::TextureCube,
            10 => ParameterType::Sampler,
            11 => ParameterType::Sampler1D,
            12 => ParameterType::Sampler2D,
            13 => ParameterType::Sampler3D,
            14 => ParameterType::SamplerCube,
            15 => ParameterType::PixelShader,
            16 => ParameterType::VertexShader,
            17 => ParameterType::PixelFragment,
            18 => ParameterType::VertexFragment,
            _ => return Err(self.error("unsupported CTAB parameter type")),
        };
        let rows = self.word(p + 4)?;
        let columns = self.word(p + 6)?;
        let elements = self.word(p + 8)?;
        let count = self.word(p + 10)? as usize;
        let member_offset = self.dword(p + 12)? as usize;
        if elements == 0
            || elements > 4096
            || count > MAX_CTAB_NODES
            || (count == 0) != (member_offset == 0)
        {
            return Err(self.error("invalid CTAB type extent"));
        }
        let mut members = Vec::new();
        match class {
            ParameterClass::Struct => {
                if count == 0 || count > MAX_CTAB_NODES - self.nodes {
                    return Err(self.error("invalid CTAB structure member count"));
                }
                self.claim(member_offset, count * 8, RegionKind::Members)?;
                members.reserve_exact(count);
                for n in 0..count {
                    let at = member_offset + n * 8;
                    let name = self.string(self.dword(at)? as usize)?;
                    if members.iter().any(|m: &StructMemberInfo| m.name == name) {
                        return Err(self.error("duplicate CTAB structure member"));
                    }
                    let type_info = self.parse_type(self.dword(at + 4)? as usize)?;
                    members.push(StructMemberInfo { name, type_info });
                }
            }
            _ => {
                if count != 0 {
                    return Err(self.error("non-struct CTAB type has members"));
                }
                let numeric = matches!(
                    parameter_type,
                    ParameterType::Bool | ParameterType::Int | ParameterType::Float
                );
                let dimensions = match class {
                    ParameterClass::Scalar => numeric && rows == 1 && columns == 1,
                    ParameterClass::Vector => numeric && rows == 1 && (1..=4).contains(&columns),
                    ParameterClass::MatrixRows | ParameterClass::MatrixColumns => {
                        numeric && (1..=4).contains(&rows) && (1..=4).contains(&columns)
                    }
                    ParameterClass::Object => !numeric && parameter_type != ParameterType::Void,
                    ParameterClass::Struct => false,
                };
                if !dimensions {
                    return Err(
                        self.error("invalid CTAB parameter dimensions or class/type pairing")
                    );
                }
            }
        }
        self.path.pop();
        Ok(TypeInfo {
            class,
            parameter_type,
            rows,
            columns,
            elements,
            members,
        })
    }
    fn defaults(
        &mut self,
        p: usize,
        register_set: u16,
        count: u16,
        ty: &TypeInfo,
    ) -> Result<Option<Vec<u32>>, Error> {
        if p == 0 {
            return Ok(None);
        }
        // This bounded metadata profile admits only raw numeric register
        // storage. BOOL has one DWORD; INT4 and FLOAT4 have four DWORDs.
        // Object/sampler default serialization is unspecified here.
        if !ty.numeric() || register_set == 3 {
            return Err(self.error("unsupported CTAB object default"));
        }
        let words = usize::from(count) * if register_set == 0 { 1 } else { 4 };
        self.claim(p, words * 4, RegionKind::Default)?;
        self.budget(words * 4)?;
        let result = (0..words)
            .map(|i| self.dword(p + i * 4))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(result))
    }
}
fn ctab(words: &[u32], offset: usize, shader: &Shader) -> Result<Vec<ConstantInfo>, Error> {
    let bytes: Vec<_> = words.iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut table = CtabReader {
        bytes: &bytes,
        offset,
        regions: Vec::new(),
        path: Vec::new(),
        nodes: 0,
        payload: 0,
    };
    table.claim(0, 28, RegionKind::Header)?;
    if table.dword(0)? != 28 {
        return Err(table.error("invalid CTAB header size"));
    }
    let version = (if shader.stage == Stage::Vertex {
        0xfffe0000
    } else {
        0xffff0000
    }) | (u32::from(shader.major) << 8)
        | u32::from(shader.minor);
    if table.dword(8)? != version {
        return Err(table.error("CTAB shader version mismatch"));
    }
    let count = table.dword(12)? as usize;
    let start = table.dword(16)? as usize;
    if count > MAX_CTAB_CONSTANTS {
        return Err(table.error("CTAB constant count limit"));
    }
    if count != 0 {
        table.claim(start, count * 20, RegionKind::Constants)?;
    } else if start > bytes.len() {
        return Err(table.error("invalid empty CTAB constant offset"));
    }
    table.string(table.dword(4)? as usize)?;
    table.string(table.dword(24)? as usize)?;
    let mut result = Vec::with_capacity(count);
    for i in 0..count {
        let p = start + i * 20;
        let name = table.string(table.dword(p)? as usize)?;
        let register_set = table.word(p + 4)?;
        let register_index = table.word(p + 6)?;
        let register_count = table.word(p + 8)?;
        let kind = match register_set {
            0 => RegisterKind::ConstBool,
            1 => RegisterKind::ConstInt,
            2 => RegisterKind::Const,
            3 => RegisterKind::Sampler,
            _ => return Err(table.error("invalid CTAB register set")),
        };
        if table.word(p + 10)? != 0
            || register_count == 0
            || register_index
                .checked_add(register_count)
                .is_none_or(|end| end > profile_limit(shader, kind))
        {
            return Err(table.error("invalid CTAB register range or reserved field"));
        }
        let type_info = table.parse_type(table.dword(p + 12)? as usize)?;
        if (register_set == 3 && !type_info.sampler())
            || (register_set != 3 && !type_info.numeric())
        {
            return Err(table.error("unsupported CTAB register/type pairing"));
        }
        let default_words = table.defaults(
            table.dword(p + 16)? as usize,
            register_set,
            register_count,
            &type_info,
        )?;
        result.push(ConstantInfo {
            name,
            register_set,
            register_index,
            register_count,
            type_info,
            default_words,
        });
    }
    Ok(result)
}
pub fn parse_bytes(bytes: &[u8]) -> Result<Shader, Error> {
    if !bytes.len().is_multiple_of(4) || bytes.len() / 4 > MAX_WORDS {
        return Err(err(0, "invalid byte stream size"));
    }
    parse(
        &bytes
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .collect::<Vec<_>>(),
    )
}
pub fn parse(words: &[u32]) -> Result<Shader, Error> {
    let (shader, count) = parse_prefix(words)?;
    if count != words.len() {
        return Err(err(count, "trailing shader tokens"));
    }
    Ok(shader)
}
pub fn parse_prefix(words: &[u32]) -> Result<(Shader, usize), Error> {
    if words.len() < 2 || words.len() > MAX_WORDS {
        return Err(err(0, "invalid word stream size"));
    }
    let stage = match words[0] >> 16 {
        0xfffe => Stage::Vertex,
        0xffff => Stage::Pixel,
        _ => return Err(err(0, "invalid shader type")),
    };
    let major = (words[0] >> 8) as u8;
    let minor = words[0] as u8;
    if !matches!(
        (stage, major, minor),
        (Stage::Vertex, 1, 1) | (Stage::Pixel, 1, 1..=4) | (_, 2, 0..=1) | (_, 3, 0)
    ) {
        return Err(err(0, "unsupported shader version"));
    }
    let mut shader = Shader {
        stage,
        major,
        minor,
        instructions: Vec::new(),
        declarations: Vec::new(),
        constants: Vec::new(),
    };
    let mut pos = 1;
    let mut seen_ctab = false;
    while pos < words.len() {
        let offset = pos;
        let token = words[pos];
        pos += 1;
        let code = token as u16;
        if code == 0xffff {
            if token != 0xffff {
                return Err(err(offset, "invalid end token"));
            }
            validate(&shader)?;
            return Ok((shader, pos));
        }
        if code == 0xfffe {
            let count = ((token >> 16) & 0x7fff) as usize;
            let end = pos
                .checked_add(count)
                .filter(|end| *end <= words.len())
                .ok_or_else(|| err(offset, "truncated comment"))?;
            if words.get(pos) == Some(&0x42415443) && count > 0 {
                if seen_ctab {
                    return Err(err(offset, "multiple CTAB comments"));
                }
                shader.constants = ctab(&words[pos + 1..end], offset, &shader)?;
                seen_ctab = true;
            }
            pos = end;
            continue;
        }
        if shader.instructions.len() >= MAX_INSTRUCTIONS
            || token & 0xe0000000 != 0
            || (major == 1 && token & 0x1f000000 != 0)
        {
            return Err(err(offset, "instruction limit or unsupported coissue"));
        }
        let controls = (token >> 16) as u8;
        let predicated = token & 0x10000000 != 0;
        if controls != 0 && !matches!(code, 41 | 45 | 66 | 94) {
            return Err(err(offset, "reserved instruction control bits"));
        }
        if code == 31 && predicated {
            return Err(err(offset, "predicated declaration"));
        }

        let (op, d, s, l) = if code == 31 {
            (Op::Nop, true, 0, 1)
        } else {
            signature(code, major, stage, controls)
                .ok_or_else(|| err(offset, "unknown or unsupported opcode"))?
        };
        let length = if major == 1 {
            usize::from(d) + s + l
        } else {
            ((token >> 24) & 15) as usize
        };
        let end = pos
            .checked_add(length)
            .filter(|e| *e <= words.len())
            .ok_or_else(|| err(offset, "truncated instruction"))?;
        let mut take = || {
            if pos >= end {
                return Err(err(offset, "insufficient instruction parameters"));
            }
            let value = words[pos];
            pos += 1;
            Ok(value)
        };
        if code == 31 {
            let usage = take()?;
            let reg = take()?;
            shader.declarations.push(declaration(usage, reg, offset)?);
        } else {
            let dst = if d {
                Some(dest(take()?, offset)?)
            } else {
                None
            };
            let mut src = Vec::new();
            for _ in 0..s {
                let t = take()?;
                let mut value = source(t, offset)?;
                if t & 0x2000 != 0 {
                    let rel = if major == 1 {
                        Source {
                            swizzle: [0; 4],
                            ..Source::new(Register::new(RegisterKind::Addr, 0))
                        }
                    } else {
                        let token = take()?;
                        if token & 0x2000 != 0 {
                            return Err(err(offset, "nested relative address"));
                        }
                        source(token, offset)?
                    };
                    if !matches!(rel.register.kind, RegisterKind::Addr | RegisterKind::Loop)
                        || rel.modifier != Modifier::None
                        || (rel.swizzle.iter().any(|c| *c != rel.swizzle[0])
                            && !(rel.register.kind == RegisterKind::Loop
                                && rel.swizzle == [0, 1, 2, 3]))
                    {
                        return Err(err(offset, "invalid relative address"));
                    }
                    value.relative = Some(Relative {
                        register: rel.register,
                        component: rel.swizzle[0],
                    });
                }
                src.push(value);
            }
            let mut literal = Vec::new();
            for _ in 0..l {
                literal.push(take()?);
            }
            let predicate = if predicated {
                Some(source(take()?, offset)?)
            } else {
                None
            };
            let comparison = if matches!(op, Op::Ifc | Op::Breakc | Op::Setp) {
                Some(match controls {
                    1 => Comparison::Gt,
                    2 => Comparison::Eq,
                    3 => Comparison::Ge,
                    4 => Comparison::Lt,
                    5 => Comparison::Ne,
                    6 => Comparison::Le,
                    _ => return Err(err(offset, "invalid comparison")),
                })
            } else {
                None
            };
            shader.instructions.push(Instruction {
                op,
                dst,
                src,
                literal,
                comparison,
                predicate,
                offset,
            });
        }
        if pos != end {
            return Err(err(offset, "instruction length mismatch"));
        }
    }
    Err(err(pos, "missing end token"))
}
/// Register count for the bounded admitted stage/model profile. A value of zero
/// indicates that the register bank is unavailable for that profile.
pub(crate) fn profile_limit(shader: &Shader, kind: RegisterKind) -> u16 {
    use RegisterKind::*;
    match (shader.stage, shader.major, kind) {
        (Stage::Vertex, 1, Temp) => 12,
        (_, 2, Temp) if shader.minor == 0 => 12,
        (Stage::Vertex, 2, Predicate) if shader.minor == 0 => 0,
        (Stage::Pixel, 2, ConstInt | ConstBool | Predicate) if shader.minor == 0 => 0,
        (Stage::Vertex, 1, Const) => 96,
        (Stage::Vertex, _, Addr) => 1,
        (Stage::Vertex, 1 | 2, Output) => 8,
        (Stage::Vertex, 3, Sampler) => 4,
        (Stage::Vertex, 1 | 2, Sampler)
        | (Stage::Vertex, _, ColorOut | DepthOut | Misc)
        | (Stage::Vertex, 3, RasterOut | AttrOut)
        | (Stage::Vertex, 1, ConstInt | ConstBool | Loop | Predicate) => 0,
        (Stage::Pixel, 1, Temp) => {
            if shader.minor == 4 {
                6
            } else {
                2
            }
        }
        (Stage::Pixel, 1, Const) => 8,
        (Stage::Pixel, 2, Const) => 32,
        (Stage::Pixel, 3, Const) => 224,
        (Stage::Pixel, 1 | 2, Input) => 2,
        (Stage::Pixel, 3, Input) => 10,
        (Stage::Pixel, 1, Addr) => {
            if shader.minor == 4 {
                6
            } else {
                4
            }
        }
        (Stage::Pixel, _, RasterOut | AttrOut | Output)
        | (
            Stage::Pixel,
            1,
            Sampler | ConstInt | ConstBool | Loop | Predicate | ColorOut | DepthOut | Misc,
        )
        | (Stage::Pixel, 2, Loop | Misc)
        | (Stage::Pixel, 3, Addr) => 0,
        _ => register_limit(kind),
    }
}
fn replicated(s: Source) -> bool {
    s.swizzle.iter().all(|c| *c == s.swizzle[0])
}
// Microsoft baseline instruction sets differ from the capability-dependent
// 2_x variants. Without an external caps/profile input, Xenora treats 2.0
// tokens conservatively as baseline and admits an explicit 2.1 token as its
// bounded extended profile. This is not a claim that every 2_x compiler uses
// minor version 1.
// https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx9-graphics-reference-asm-ps-instructions-ps-2-0
// https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx9-graphics-reference-asm-vs-instructions-vs-2-0
fn opcode_allowed(shader: &Shader, op: Op) -> bool {
    use Op::*;
    if shader.major == 2 && shader.minor == 0 {
        let extended = match shader.stage {
            Stage::Vertex => matches!(op, Setp | Ifc | Break | Breakc | Breakp),
            Stage::Pixel => matches!(
                op,
                Setp | Dsx
                    | Dsy
                    | Texldd
                    | DefI
                    | DefB
                    | If
                    | Ifc
                    | Else
                    | Endif
                    | Rep
                    | Endrep
                    | Break
                    | Breakc
                    | Breakp
            ),
        };
        if extended {
            return false;
        }
    }
    match (shader.stage, shader.major) {
        (Stage::Vertex, 1) => matches!(
            op,
            Nop | Mov
                | Add
                | Sub
                | Mad
                | Mul
                | Rcp
                | Rsq
                | Dp3
                | Dp4
                | Min
                | Max
                | Slt
                | Sge
                | Lit
                | Dst
                | Frc
                | M4x4
                | M4x3
                | M3x4
                | M3x3
                | M3x2
                | Def
        ),
        (Stage::Vertex, 2) => !matches!(
            op,
            Cmp | Dp2add | Dsx | Dsy | Texld | Texldl | Texldp | Texldb | Texldd | Texkill
        ),
        (Stage::Vertex, 3) => !matches!(
            op,
            Cmp | Dp2add | Dsx | Dsy | Texld | Texldp | Texldb | Texldd | Texkill
        ),
        (Stage::Pixel, 1) => {
            matches!(
                op,
                Nop | Mov | Add | Sub | Mad | Mul | Dp3 | Lrp | Def | Texkill
            ) || shader.minor >= 2 && matches!(op, Dp4 | Cmp)
        }
        (Stage::Pixel, 2) => !matches!(
            op,
            Lit | Dst | Slt | Sge | Sgn | Mova | Loop | Endloop | Texldl
        ),
        (Stage::Pixel, 3) => !matches!(op, Lit | Dst | Slt | Sge | Sgn | Mova),
        _ => false,
    }
}
fn relative_allowed(shader: &Shader, s: Source, r: Relative) -> bool {
    use RegisterKind::*;
    if r.register.index != 0 || r.component > 3 || (r.register.kind == Loop && r.component != 0) {
        return false;
    }
    match (shader.stage, shader.major, s.register.kind, r.register.kind) {
        (Stage::Vertex, 1, Const, Addr) => r.component == 0,
        (Stage::Vertex, 2, Const, Addr | Loop)
        | (Stage::Vertex, 3, Const | Input, Addr | Loop)
        | (Stage::Pixel, 3, Input, Loop) => true,
        _ => false,
    }
}
/// Validate structured flow for both parsed programs and synthesized shaders.
pub fn validate(shader: &Shader) -> Result<(), Error> {
    use Op::*;
    let mut stack = Vec::new();
    if !matches!(
        (shader.stage, shader.major, shader.minor),
        (Stage::Vertex, 1, 1) | (Stage::Pixel, 1, 1..=4) | (_, 2, 0..=1) | (_, 3, 0)
    ) {
        return Err(err(0, "unsupported shader version"));
    }
    if shader.instructions.len() > MAX_INSTRUCTIONS {
        return Err(err(0, "instruction limit"));
    }
    for d in &shader.declarations {
        let allowed = match shader.stage {
            Stage::Vertex => {
                d.register.kind == RegisterKind::Input
                    || shader.major == 3
                        && matches!(
                            d.register.kind,
                            RegisterKind::Output | RegisterKind::Sampler
                        )
            }
            Stage::Pixel => match shader.major {
                1 => false,
                2 => matches!(
                    d.register.kind,
                    RegisterKind::Input | RegisterKind::Addr | RegisterKind::Sampler
                ),
                _ => matches!(
                    d.register.kind,
                    RegisterKind::Input | RegisterKind::Misc | RegisterKind::Sampler
                ),
            },
        };
        if !allowed
            || d.register.index >= profile_limit(shader, d.register.kind)
            || d.index > 15
            || !matches!(
                d.register.kind,
                RegisterKind::Input
                    | RegisterKind::Output
                    | RegisterKind::Addr
                    | RegisterKind::Sampler
                    | RegisterKind::Misc
            )
        {
            return Err(err(0, "invalid declaration register"));
        }
        if d.register.kind == RegisterKind::Sampler
            && !matches!(
                d.usage,
                Usage::Sampler2D | Usage::SamplerCube | Usage::SamplerVolume
            )
        {
            return Err(err(0, "invalid sampler declaration"));
        }
    }
    for (n, d) in shader.declarations.iter().enumerate() {
        if shader.declarations[..n]
            .iter()
            .any(|previous| previous.register == d.register)
        {
            return Err(err(0, "duplicate declaration"));
        }
    }
    let mut depth_written = false;
    let mut colors_written = 0u8;
    for i in &shader.instructions {
        if !opcode_allowed(shader, i.op) {
            return Err(err(i.offset, "opcode unavailable for shader stage/model"));
        }
        let (has_dst, sources, literals) = match i.op {
            Nop | Else | Endif | Endrep | Endloop | Break => (false, 0, 0),
            If | Rep | Breakp => (false, 1, 0),
            Ifc | Loop | Breakc => (false, 2, 0),
            Def | DefI => (true, 0, 4),
            DefB => (true, 0, 1),
            Texkill => (true, 0, 0),
            Mov | Rcp | Rsq | Exp | Log | Lit | Frc | Abs | Nrm | Mova | Dsx | Dsy => (true, 1, 0),
            Sincos => (true, if shader.major == 2 { 3 } else { 1 }, 0),
            Add | Sub | Mul | Dp3 | Dp4 | Min | Max | Slt | Sge | Dst | M4x4 | M4x3 | M3x4
            | M3x3 | M3x2 | Pow | Crs | Texld | Texldl | Texldp | Texldb | Setp => (true, 2, 0),
            Mad | Lrp | Sgn | Cmp | Dp2add => (true, 3, 0),
            Texldd => (true, 4, 0),
        };
        if i.dst.is_some() != has_dst
            || i.src.len() != sources
            || i.literal.len() != literals
            || i.comparison.is_some() != matches!(i.op, Ifc | Breakc | Setp)
        {
            return Err(err(i.offset, "invalid instruction operands"));
        }
        if let Some(d) = i.dst {
            if d.register.index >= profile_limit(shader, d.register.kind)
                || d.mask == 0
                || d.mask > 15
                || !(-3..=3).contains(&d.shift)
            {
                return Err(err(i.offset, "invalid destination"));
            }
            let valid = match i.op {
                Def => d.register.kind == RegisterKind::Const,
                DefI => d.register.kind == RegisterKind::ConstInt,
                DefB => d.register.kind == RegisterKind::ConstBool,
                Mova => d.register.kind == RegisterKind::Addr,
                Setp => d.register.kind == RegisterKind::Predicate,
                Texkill => matches!(d.register.kind, RegisterKind::Addr | RegisterKind::Temp),
                Texld | Texldl | Texldp | Texldb | Texldd => d.register.kind == RegisterKind::Temp,
                Mov if d.register.kind == RegisterKind::Addr => {
                    shader.stage == Stage::Vertex
                        && shader.major == 1
                        && d.mask == 1
                        && !d.saturate
                        && replicated(i.src[0])
                }
                _ => matches!(
                    d.register.kind,
                    RegisterKind::Temp
                        | RegisterKind::RasterOut
                        | RegisterKind::AttrOut
                        | RegisterKind::Output
                        | RegisterKind::ColorOut
                        | RegisterKind::DepthOut
                ),
            };
            if !valid {
                return Err(err(i.offset, "wrong destination register kind"));
            }
            if d.shift != 0 && !(shader.stage == Stage::Pixel && shader.major == 1) {
                return Err(err(i.offset, "destination shift unavailable in profile"));
            }
            // The CPU rasterizer and Metal fragment interface select written
            // targets statically. Admit unconditional color writes only; a
            // legal shader whose static control flow suppresses an output
            // needs a per-invocation output-presence model first.
            // https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx9-graphics-reference-asm-ps-registers-output-color
            if d.register.kind == RegisterKind::ColorOut {
                if !stack.is_empty() || i.predicate.is_some() {
                    return Err(err(i.offset, "conditional color output is unsupported"));
                }
                let bit = 1u8 << d.register.index;
                if shader.major == 2
                    && (colors_written & bit != 0
                        || i.op != Mov
                        || d.mask != 15
                        || d.saturate
                        || d.shift != 0
                        || i.src[0].swizzle != [0, 1, 2, 3]
                        || i.src[0].modifier != Modifier::None
                        || i.src[0].relative.is_some())
                {
                    return Err(err(i.offset, "invalid SM2 color output form"));
                }
                colors_written |= bit;
            }
            if d.register.kind == RegisterKind::DepthOut {
                if d.mask != 15
                    || i.src.iter().any(|s| !replicated(*s))
                    || !stack.is_empty()
                    || i.predicate.is_some()
                    || (shader.major == 2
                        && (depth_written
                            || i.op != Mov
                            || d.saturate
                            || i.src[0].modifier != Modifier::None))
                {
                    return Err(err(i.offset, "unsupported depth output form"));
                }
                depth_written = true;
            }
            if matches!(i.op, Def | DefI | DefB)
                && (!stack.is_empty() || d.mask != 15 || d.saturate || d.shift != 0)
            {
                return Err(err(i.offset, "invalid constant definition form"));
            }
        }
        if let Some(p) = i.predicate
            && (shader.major == 2 && shader.minor == 0
                || p.register.kind != RegisterKind::Predicate
                || !matches!(p.modifier, Modifier::None | Modifier::Not)
                || p.relative.is_some()
                || !replicated(p)
                || matches!(
                    i.op,
                    If | Ifc
                        | Else
                        | Endif
                        | Rep
                        | Endrep
                        | Loop
                        | Endloop
                        | Break
                        | Breakc
                        | Breakp
                        | Def
                        | DefI
                        | DefB
                        | Texkill
                ))
        {
            return Err(err(i.offset, "invalid predicate"));
        }
        if i.op == Sgn
            && (i.src[1].register.kind != RegisterKind::Temp
                || i.src[2].register.kind != RegisterKind::Temp
                || i.src[1].register == i.src[2].register)
        {
            return Err(err(i.offset, "invalid sign scratch registers"));
        }
        for s in i.src.iter().chain(i.predicate.iter()) {
            let modifier_allowed = match s.modifier {
                Modifier::None | Modifier::Neg => true,
                Modifier::Abs | Modifier::AbsNeg => shader.major == 3,
                Modifier::Not => matches!(
                    s.register.kind,
                    RegisterKind::Predicate | RegisterKind::ConstBool
                ),
                Modifier::Bias
                | Modifier::BiasNeg
                | Modifier::Sign
                | Modifier::SignNeg
                | Modifier::Complement => shader.stage == Stage::Pixel && shader.major == 1,
                Modifier::X2 | Modifier::X2Neg | Modifier::Dz | Modifier::Dw => {
                    shader.stage == Stage::Pixel && shader.major == 1 && shader.minor == 4
                }
            };
            if !modifier_allowed {
                return Err(err(i.offset, "source modifier unavailable in profile"));
            }
            if s.register.index >= profile_limit(shader, s.register.kind)
                || s.swizzle.iter().any(|c| *c > 3)
                || matches!(
                    s.register.kind,
                    RegisterKind::Output
                        | RegisterKind::RasterOut
                        | RegisterKind::AttrOut
                        | RegisterKind::ColorOut
                        | RegisterKind::DepthOut
                )
            {
                return Err(err(i.offset, "invalid source"));
            }
            if let Some(relative) = s.relative
                && (!relative_allowed(shader, *s, relative)
                    || (relative.register.kind == RegisterKind::Loop && !stack.contains(&Loop)))
            {
                return Err(err(i.offset, "invalid relative register"));
            }
            if s.register.kind == RegisterKind::Loop && i.op != Loop && !stack.contains(&Loop) {
                return Err(err(i.offset, "loop counter outside loop"));
            }
        }
        if i.op == Loop
            && (i.src[0].register.kind != RegisterKind::Loop
                || i.src[1].register.kind != RegisterKind::ConstInt)
        {
            return Err(err(i.offset, "invalid loop operands"));
        }
        if i.op == Rep && i.src[0].register.kind != RegisterKind::ConstInt {
            return Err(err(i.offset, "repeat count must be integer constant"));
        }
        if i.op == If
            && !matches!(
                i.src[0].register.kind,
                RegisterKind::ConstBool | RegisterKind::Predicate
            )
        {
            return Err(err(i.offset, "if condition must be boolean or predicate"));
        }
        if i.op == Breakp && i.src[0].register.kind != RegisterKind::Predicate {
            return Err(err(i.offset, "break predicate register required"));
        }
        let texture = matches!(i.op, Texld | Texldl | Texldp | Texldb | Texldd);
        if i.src
            .iter()
            .enumerate()
            .any(|(n, s)| (s.register.kind == RegisterKind::Sampler) != (texture && n == 1))
        {
            return Err(err(i.offset, "unexpected sampler operand"));
        }
        if texture
            && (i.src[1].modifier != Modifier::None
                || i.src[1].swizzle != [0, 1, 2, 3]
                || i.src[1].relative.is_some())
        {
            return Err(err(i.offset, "unsupported sampler swizzle or modifier"));
        }
        if texture
            && shader.major == 2
            && i.op != Texldd
            && (i.dst.is_some_and(|d| d.mask != 15)
                || !matches!(
                    i.src[0].register.kind,
                    RegisterKind::Addr | RegisterKind::Temp
                )
                || i.src[0].modifier != Modifier::None
                || i.src[0].swizzle != [0, 1, 2, 3])
        {
            return Err(err(i.offset, "invalid SM2 sampling operands"));
        }
        if texture
            && !shader
                .declarations
                .iter()
                .any(|d| d.register == i.src[1].register)
        {
            return Err(err(i.offset, "missing sampler declaration"));
        }
        if shader.stage == Stage::Vertex
            && matches!(i.op, Dsx | Dsy | Texkill | Texldb | Texldd | Texld | Texldp)
        {
            return Err(err(i.offset, "pixel-only opcode"));
        }
        if matches!(i.op, M4x4 | M4x3 | M3x4 | M3x3 | M3x2) {
            let last = match i.op {
                M4x4 | M3x4 => 3,
                M4x3 | M3x3 => 2,
                _ => 1,
            };
            if i.src[1].register.index + last >= profile_limit(shader, i.src[1].register.kind) {
                return Err(err(i.offset, "matrix register extent"));
            }
        }
        match i.op {
            If | Ifc | Rep | Loop => {
                if stack.len() >= 24 {
                    return Err(err(i.offset, "flow nesting limit"));
                }
                stack.push(i.op);
            }
            Else => {
                if !matches!(stack.last(), Some(If | Ifc)) {
                    return Err(err(i.offset, "unmatched else"));
                }
                if let Some(last) = stack.last_mut() {
                    *last = Else;
                }
            }
            Endif | Endrep | Endloop => {
                let opener = stack.pop();
                let matches = match i.op {
                    Endif => matches!(opener, Some(If | Ifc | Else)),
                    Endrep => opener == Some(Rep),
                    Endloop => opener == Some(Loop),
                    _ => false,
                };
                if !matches {
                    return Err(err(i.offset, "unmatched flow end"));
                }
            }
            Break | Breakc | Breakp if !stack.iter().any(|op| matches!(op, Rep | Loop)) => {
                return Err(err(i.offset, "break outside loop"));
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(err(0, "unterminated flow"));
    }
    if shader.stage == Stage::Pixel
        && shader.major == 2
        && (colors_written == 0 || colors_written & (colors_written + 1) != 0)
    {
        return Err(err(
            0,
            "SM2 requires a contiguous color-output prefix starting at oC0",
        ));
    }
    Ok(())
}
