// SPDX-License-Identifier: GPL-3.0-or-later
//! Metal source generation for validated Direct3D 9 vertex/fragment pairs.
//! Native callers must preflight concrete inputs with the bounded CPU evaluator.
//! The emitted clamp guards relative indices against native array overrun; the
//! CPU evaluator rejects out-of-profile indices and loop bounds before submission.
use crate::{
    Error,
    bytecode::*,
    raster::{VertexElement, VertexFormat},
};
use std::fmt::Write;
fn reg(r: Register) -> String {
    let name = match r.kind {
        RegisterKind::Temp => "r",
        RegisterKind::Input => "v",
        RegisterKind::Const => "c",
        RegisterKind::Addr => "a",
        RegisterKind::RasterOut => "ro",
        RegisterKind::AttrOut => "ao",
        RegisterKind::Output => "o",
        RegisterKind::ColorOut => "co",
        RegisterKind::DepthOut => "depth",
        RegisterKind::Sampler => "tex",
        RegisterKind::ConstInt => "ci",
        RegisterKind::ConstBool => "cb",
        RegisterKind::Loop => "al",
        RegisterKind::Predicate => "p",
        RegisterKind::Misc => "misc",
    };
    format!("{name}[{}]", r.index)
}
fn swiz(s: [u8; 4]) -> String {
    s.into_iter()
        .map(|x| ['x', 'y', 'z', 'w'].get(x as usize).copied().unwrap_or('x'))
        .collect()
}
fn source(s: Source) -> String {
    let base = if let Some(rel) = s.relative {
        format!(
            "{}[clamp({}+int({}.{}),0,{})]",
            if s.register.kind == RegisterKind::Input {
                "v"
            } else {
                "c"
            },
            s.register.index,
            reg(rel.register),
            swiz([rel.component; 4]).chars().next().unwrap_or('x'),
            if s.register.kind == RegisterKind::Input {
                15
            } else {
                255
            }
        )
    } else {
        reg(s.register)
    };
    let v = format!("float4({base}).{}", swiz(s.swizzle));
    match s.modifier {
        Modifier::None => v,
        Modifier::Neg => format!("(-{v})"),
        Modifier::Bias => format!("({v}-0.5f)"),
        Modifier::BiasNeg => format!("(0.5f-{v})"),
        Modifier::Sign => format!("(2.0f*{v}-1.0f)"),
        Modifier::SignNeg => format!("(1.0f-2.0f*{v})"),
        Modifier::Complement => format!("(1.0f-{v})"),
        Modifier::X2 => format!("(2.0f*{v})"),
        Modifier::X2Neg => format!("(-2.0f*{v})"),
        Modifier::Dz => format!("({v}/({v}).z)"),
        Modifier::Dw => format!("({v}/({v}).w)"),
        Modifier::Abs => format!("abs({v})"),
        Modifier::AbsNeg => format!("(-abs({v}))"),
        Modifier::Not => format!("float4({v}==0.0f)"),
    }
}
fn cmp(c: Option<Comparison>) -> &'static str {
    match c.unwrap_or(Comparison::Eq) {
        Comparison::Gt => ">",
        Comparison::Eq => "==",
        Comparison::Ge => ">=",
        Comparison::Lt => "<",
        Comparison::Ne => "!=",
        Comparison::Le => "<=",
    }
}
fn error(i: &Instruction, message: &str) -> Error {
    Error::new(i.offset, message)
}
fn emit_instruction(out: &mut String, i: &Instruction, shader: &Shader) -> Result<(), Error> {
    use Op::*;
    if let Some(p) = i.predicate {
        let _ = writeln!(out, "if (({}).x!=0.0f) {{", source(p));
    }
    let src = i.src.iter().map(|s| source(*s)).collect::<Vec<_>>();
    let a = src.first().map(String::as_str).unwrap_or("float4(0)");
    let b = src.get(1).map(String::as_str).unwrap_or("float4(0)");
    let c = src.get(2).map(String::as_str).unwrap_or("float4(0)");
    let d = src.get(3).map(String::as_str).unwrap_or("float4(0)");
    let cond = format!("({a}).x {} ({b}).x", cmp(i.comparison));
    let value = match i.op {
        Nop => None,
        If => {
            let _ = writeln!(out, "if (({a}).x!=0.0f) {{");
            None
        }
        Ifc => {
            let _ = writeln!(out, "if ({cond}) {{");
            None
        }
        Else => {
            let _ = writeln!(out, "}} else {{");
            None
        }
        Endif | Endrep => {
            let _ = writeln!(out, "}}");
            None
        }
        Rep => {
            let _ = writeln!(
                out,
                "for (int loop{}=0; loop{}<min(255,int(({a}).x)); ++loop{}) {{",
                i.offset, i.offset, i.offset
            );
            None
        }
        Loop => {
            let _ = writeln!(
                out,
                "{{ float4 saved_al=al[0]; for (int loop{}=0; loop{}<min(255,int(({b}).x)); ++loop{}) {{ al[0]=float4(({b}).y+float(loop{})*({b}).z);",
                i.offset, i.offset, i.offset, i.offset
            );
            None
        }
        Endloop => {
            let _ = writeln!(out, "}} al[0]=saved_al; }}");
            None
        }
        Break => {
            let _ = writeln!(out, "break;");
            None
        }
        Breakc => {
            let _ = writeln!(out, "if ({cond}) break;");
            None
        }
        Breakp => {
            let _ = writeln!(out, "if (({a}).x!=0.0f) break;");
            None
        }
        Def | DefI | DefB => {
            let dst = i.dst.ok_or_else(|| error(i, "no constant destination"))?;
            let name = reg(dst.register);
            let s = i.literal.as_slice();
            match (i.op, s) {
                (Def, [x, y, z, w]) => {
                    let _ = writeln!(out, "{name}=as_type<float4>(uint4({x}u,{y}u,{z}u,{w}u));");
                }
                (DefI, [x, y, z, w]) => {
                    let _ = writeln!(out, "{name}=as_type<int4>(uint4({x}u,{y}u,{z}u,{w}u));");
                }
                (DefB, [x]) => {
                    let _ = writeln!(out, "{name}={x}u!=0u;");
                }
                _ => return Err(error(i, "invalid definition")),
            }
            None
        }
        Texkill => {
            if shader.stage != Stage::Pixel {
                return Err(error(i, "kill in vertex shader"));
            }
            let dst = reg(i
                .dst
                .ok_or_else(|| error(i, "missing kill source"))?
                .register);
            let components = ".xyz";
            let _ = writeln!(out, "if (any({dst}{components}<0.0f)) discard_fragment();");
            None
        }
        Mov => Some(a.to_owned()),
        Add => Some(format!("{a}+{b}")),
        Sub => Some(format!("{a}-{b}")),
        Mul => Some(format!("{a}*{b}")),
        Mad => Some(format!("{a}*{b}+{c}")),
        Rcp => Some(format!("float4(1.0f/({a}).x)")),
        Rsq => Some(format!("float4(rsqrt(abs(({a}).x)))")),
        Dp3 => Some(format!("float4(dot(({a}).xyz,({b}).xyz))")),
        Dp4 => Some(format!("float4(dot({a},{b}))")),
        Dp2add => Some(format!("float4(dot(({a}).xy,({b}).xy)+({c}).x)")),
        Min => Some(format!("min({a},{b})")),
        Max => Some(format!("max({a},{b})")),
        Slt => Some(format!("float4({a}<{b})")),
        Sge => Some(format!("float4({a}>={b})")),
        Exp => Some(format!("float4(exp2(({a}).x))")),
        Log => Some(format!("float4(log2(abs(({a}).x)))")),
        Pow => Some(format!("float4(pow(abs(({a}).x),({b}).x))")),
        Frc => Some(format!("fract({a})")),
        Lrp => Some(format!("{a}*{b}+(1.0f-{a})*{c}")),
        Crs => Some(format!("float4(cross(({a}).xyz,({b}).xyz),1.0f)")),
        Nrm => Some(format!("({a}/length(({a}).xyz))")),
        Sincos => Some(format!("float4(cos(({a}).x),sin(({a}).x),0,0)")),
        Lit => Some(format!(
            "float4(1,max(({a}).x,0.0f),({a}).x>0.0f?pow(max(({a}).y,0.0f),clamp(({a}).w,-128.0f,128.0f)):0.0f,1)"
        )),
        Dst => Some(format!("float4(1,({a}).y*({b}).y,({a}).z,({b}).w)")),
        Cmp => Some(format!("select({c},{b},{a}>=0.0f)")),
        Abs => Some(format!("abs({a})")),
        Sgn => Some(format!("sign({a})")),
        Mova => Some(format!("rint({a})")),
        Setp => Some(format!("float4({a}{}{b})", cmp(i.comparison))),
        Dsx | Dsy => {
            if shader.stage != Stage::Pixel {
                return Err(error(i, "derivative outside fragment"));
            }
            Some(format!(
                "{}({a})",
                if i.op == Dsx { "dfdx" } else { "dfdy" }
            ))
        }
        M4x4 | M4x3 | M3x4 | M3x3 | M3x2 => {
            let (n, m) = match i.op {
                M4x4 => (4, 4),
                M4x3 => (4, 3),
                M3x4 => (3, 4),
                M3x3 => (3, 3),
                _ => (3, 2),
            };
            let mut row = *i
                .src
                .get(1)
                .ok_or_else(|| error(i, "missing matrix source"))?;
            let mut rows = vec![];
            let ext = if n == 3 { ".xyz" } else { "" };
            for _ in 0..m {
                rows.push(format!("dot(({a}){ext},({}){ext})", source(row)));
                row.register.index = row
                    .register
                    .index
                    .checked_add(1)
                    .ok_or_else(|| error(i, "matrix register overflow"))?;
            }
            rows.resize(4, "0.0f".to_owned());
            Some(format!("float4({})", rows.join(",")))
        }
        Texld | Texldl | Texldp | Texldb | Texldd => {
            let slot = i
                .src
                .get(1)
                .filter(|s| s.register.kind == RegisterKind::Sampler)
                .ok_or_else(|| error(i, "missing sampler"))?
                .register
                .index;
            let declaration = shader
                .declarations
                .iter()
                .find(|d| d.register.kind == RegisterKind::Sampler && d.register.index == slot)
                .ok_or_else(|| error(i, "missing sampler declaration"))?;
            let (ext, grad) = match declaration.usage {
                Usage::Sampler2D => ("xy", "gradient2d"),
                Usage::SamplerCube => ("xyz", "gradientcube"),
                _ => return Err(error(i, "texture dimension unavailable")),
            };
            let coords = if i.op == Texldp {
                format!("(({a})/({a}).w).{ext}")
            } else {
                format!("({a}).{ext}")
            };
            let extra = match i.op {
                Texldl => format!(",level(({a}).w)"),
                Texldb => format!(",bias(({a}).w)"),
                Texldd => format!(",{grad}(({c}).{ext},({d}).{ext})"),
                _ => String::new(),
            };
            Some(format!("tex{slot}.sample(samp{slot},{coords}{extra})"))
        }
    };
    if let Some(mut value) = value {
        let dst = i.dst.ok_or_else(|| error(i, "missing destination"))?;
        if shader.stage == Stage::Vertex
            && shader.major == 1
            && i.op == Op::Mov
            && dst.register.kind == RegisterKind::Addr
        {
            value = format!("floor({value})");
        }
        if dst.shift != 0 {
            value = format!("({value})*{:?}f", 2f32.powi(dst.shift as i32));
        }
        if dst.saturate {
            value = format!("saturate({value})");
        }
        let mask: String = (0..4)
            .filter(|n| dst.mask & (1 << n) != 0)
            .map(|n| ['x', 'y', 'z', 'w'][n])
            .collect();
        if mask.is_empty() {
            return Err(error(i, "empty mask"));
        }
        let _ = writeln!(out, "{}.{}=({value}).{};", reg(dst.register), mask, mask);
    }
    if i.predicate.is_some() {
        let _ = writeln!(out, "}}");
    }
    Ok(())
}
fn resources(shader: &Shader) -> Result<String, Error> {
    let mut out = String::new();
    for d in &shader.declarations {
        if d.register.kind != RegisterKind::Sampler {
            continue;
        }
        let name = match d.usage {
            Usage::Sampler2D => "texture2d",
            Usage::SamplerCube => "texturecube",
            _ => return Err(Error::new(0, "unsupported sampler declaration")),
        };
        let i = d.register.index;
        let _ = write!(
            out,
            ", {name}<float> tex{i} [[texture({i})]], sampler samp{i} [[sampler({i})]]"
        );
    }
    Ok(out)
}
const VARIABLES: &str = "float4 r[32]={},v[16]={},c[256],a[8]={},ro[3]={},ao[2]={},o[12]={},co[4]={},depth[1]={},al[1]={},p[1]={},misc[2]={}; int4 ci[16]; uint cb[16]; for(uint j=0;j<256;++j)c[j]=cf[j]; for(uint j=0;j<16;++j){ci[j]=ic[j];cb[j]=bc[j];}";
const CONSTANT_BINDINGS: &str = "constant float4* cf [[buffer(2)]], constant int4* ic [[buffer(3)]], constant uint* bc [[buffer(4)]]";
fn linkage(vs: &Shader, ps: &Shader) -> Vec<(Register, Usage, u8)> {
    if ps.major >= 3 {
        ps.declarations
            .iter()
            .filter(|d| d.register.kind == RegisterKind::Input)
            .map(|d| (d.register, d.usage, d.index))
            .collect()
    } else if vs.major >= 3 {
        vs.declarations
            .iter()
            .filter(|d| {
                d.register.kind == RegisterKind::Output
                    && matches!(d.usage, Usage::Color | Usage::TexCoord)
            })
            .map(|d| {
                (
                    Register::new(
                        if d.usage == Usage::Color {
                            RegisterKind::Input
                        } else {
                            RegisterKind::Addr
                        },
                        d.index as u16,
                    ),
                    d.usage,
                    d.index,
                )
            })
            .collect()
    } else {
        (0..2)
            .map(|n| (Register::new(RegisterKind::Input, n), Usage::Color, n as u8))
            .chain((0..8).map(|n| {
                (
                    Register::new(RegisterKind::Addr, n),
                    Usage::TexCoord,
                    n as u8,
                )
            }))
            .collect()
    }
}
fn output(vs: &Shader, usage: Usage, index: u8) -> Option<Register> {
    if vs.major >= 3 {
        vs.declarations
            .iter()
            .find(|d| {
                d.register.kind == RegisterKind::Output && d.usage == usage && d.index == index
            })
            .map(|d| d.register)
    } else {
        match usage {
            Usage::Position => Some(Register::new(RegisterKind::RasterOut, 0)),
            Usage::Color => Some(Register::new(RegisterKind::AttrOut, index as u16)),
            Usage::TexCoord => Some(Register::new(RegisterKind::Output, index as u16)),
            _ => None,
        }
    }
}
/// Emit a paired render pipeline with explicit stage-local constant buffers.
pub fn emit(vs: &Shader, ps: &Shader) -> Result<String, Error> {
    emit_impl(vs, ps, None)
}
/// Emit a vertex entry using Metal's typed attribute fetch and the guest
/// register assignment. The native pipeline must install the matching
/// MTLVertexDescriptor. Missing vector channels follow VertexFormat::decode.
pub fn emit_layout(vs: &Shader, ps: &Shader, elements: &[VertexElement]) -> Result<String, Error> {
    if elements.is_empty() || elements.len() > 16 {
        return Err(Error::new(0, "invalid vertex attribute count"));
    }
    for (i, element) in elements.iter().enumerate() {
        if element.register >= 16
            || element.stream >= 8
            || elements[..i].iter().any(|e| e.register == element.register)
        {
            return Err(Error::new(
                0,
                "invalid or duplicate vertex attribute register",
            ));
        }
    }
    emit_impl(vs, ps, Some(elements))
}
fn emit_impl(vs: &Shader, ps: &Shader, layout: Option<&[VertexElement]>) -> Result<String, Error> {
    validate(vs)?;
    validate(ps)?;
    if vs.stage != Stage::Vertex || ps.stage != Stage::Pixel {
        return Err(Error::new(0, "shader stage mismatch"));
    }
    let mut out = String::from(
        "#include <metal_stdlib>\nusing namespace metal;\nstruct Varyings { float4 position [[position]];\n",
    );
    let links = linkage(vs, ps);
    for (n, _) in links.iter().enumerate() {
        let _ = writeln!(out, "float4 iv{n} [[user(locn{n})]];");
    }
    let _ = writeln!(out, "}};");
    if let Some(elements) = layout {
        let _ = writeln!(out, "struct VertexAttributes {{");
        for element in elements {
            let ty = match element.format {
                VertexFormat::Float1 => "float",
                VertexFormat::Float2 | VertexFormat::Short2N => "float2",
                VertexFormat::Float3 => "float3",
                VertexFormat::Ubyte4 => "uint4",
                _ => "float4",
            };
            let register = element.register;
            let _ = writeln!(out, "{ty} a{register} [[attribute({register})]];");
        }
        let _ = writeln!(
            out,
            "}}; vertex Varyings d3d9_vertex(VertexAttributes attributes [[stage_in]], {CONSTANT_BINDINGS}{}) {{ {VARIABLES}",
            resources(vs)?
        );
        for element in elements {
            let n = element.register;
            let value = match element.format {
                VertexFormat::Float1 => format!("float4(attributes.a{n},0.0f,0.0f,1.0f)"),
                VertexFormat::Float2 | VertexFormat::Short2N => {
                    format!("float4(attributes.a{n},0.0f,1.0f)")
                }
                VertexFormat::Float3 => format!("float4(attributes.a{n},1.0f)"),
                VertexFormat::Ubyte4 => format!("float4(attributes.a{n})"),
                _ => format!("attributes.a{n}"),
            };
            let _ = writeln!(out, "v[{n}]={value};");
        }
    } else {
        let _ = writeln!(
            out,
            "vertex Varyings d3d9_vertex(uint vid [[vertex_id]], device const float4* vertices [[buffer(0)]], {CONSTANT_BINDINGS}{}) {{ {VARIABLES} for(uint j=0;j<16;++j)v[j]=vertices[vid*16+j];",
            resources(vs)?
        );
    }
    for i in &vs.instructions {
        emit_instruction(&mut out, i, vs)?;
    }
    let pos = output(vs, Usage::Position, 0)
        .or_else(|| output(vs, Usage::PositionT, 0))
        .ok_or_else(|| Error::new(0, "missing vertex position declaration"))?;
    let _ = writeln!(out, "Varyings result; result.position={};", reg(pos));
    for (n, (_, usage, index)) in links.iter().enumerate() {
        let value = output(vs, *usage, *index)
            .map(reg)
            .unwrap_or_else(|| "float4(0)".to_owned());
        let _ = writeln!(out, "result.iv{n}={value};");
    }
    let _ = writeln!(out, "return result; }}");
    let depth = ps.instructions.iter().any(|i| {
        i.dst
            .is_some_and(|d| d.register.kind == RegisterKind::DepthOut)
    });
    let colors: [bool; 4] = std::array::from_fn(|n| {
        ps.major == 1 && n == 0
            || ps.instructions.iter().any(|i| {
                i.dst.is_some_and(|d| {
                    d.register.kind == RegisterKind::ColorOut && d.register.index as usize == n
                })
            })
    });
    let _ = writeln!(out, "struct FragmentOut {{");
    for (n, enabled) in colors.iter().enumerate() {
        if *enabled {
            let _ = writeln!(out, "float4 color{n} [[color({n})]];");
        }
    }
    if depth {
        let _ = writeln!(out, "float depth [[depth(any)]];");
    }
    let _ = writeln!(
        out,
        "}}; fragment FragmentOut d3d9_fragment(Varyings input [[stage_in]], bool front [[front_facing]], {CONSTANT_BINDINGS}{}) {{ {VARIABLES} misc[0]=input.position; misc[0].xy-=0.5f; misc[1]=float4(front?1.0f:-1.0f);",
        resources(ps)?
    );
    for (n, (register, _, _)) in links.iter().enumerate() {
        let _ = writeln!(out, "{}=input.iv{n};", reg(*register));
    }
    for i in &ps.instructions {
        emit_instruction(&mut out, i, ps)?;
    }
    if ps.major == 1 {
        let _ = writeln!(out, "co[0]=r[0];");
    }
    let _ = writeln!(out, "// d3d9_alpha_test\nFragmentOut result;");
    for (n, enabled) in colors.iter().enumerate() {
        if *enabled {
            let _ = writeln!(out, "result.color{n}=co[{n}];");
        }
    }
    if depth {
        let _ = writeln!(out, "result.depth=depth[0].x;");
    }
    let _ = writeln!(out, "return result; }}");
    Ok(out)
}
