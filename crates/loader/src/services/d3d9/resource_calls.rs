// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded Direct3D 9 resource creation, transfers and COM child methods.
use super::resources::*;
use super::*;
use xenora_d3d9::bytecode::{MAX_WORDS, Stage, parse_prefix};
use xenora_d3d9::raster::Rect;

const MORE_DATA: u64 = 0x8876_0867;
const MAX_PRIVATE_DATA: usize = 4096;
const DECL_END: [u8; 8] = [0xff, 0, 0, 0, 17, 0, 0, 0];

fn word(args: &Win64Args, memory: &GuestMemory, n: usize) -> Hr<u32> {
    Ok(arg(args, memory, n)? as u32)
}
fn prepare(memory: &mut GuestMemory, out: u64, shared: u64) -> Hr<()> {
    if shared != 0 {
        return Err(D3DERR_NOTAVAILABLE);
    }
    ptr(memory, out, 0)
}
fn desc_bytes(desc: ImageDesc) -> Hr<usize> {
    let (unit, size) = match desc.format {
        DXT1 => (4, 8),
        DXT2 | DXT3 | DXT4 | DXT5 => (4, 16),
        A16B16G16R16F => (1, 8),
        A8R8G8B8 | X8R8G8B8 | R32F | D24S8 | D32F => (1, 4),
        _ => return Err(D3DERR_INVALIDCALL),
    };
    if desc.width == 0
        || desc.height == 0
        || desc.width > MAX_DIM
        || desc.height > MAX_DIM
        || u64::from(desc.width) * u64::from(desc.height) > 4_194_304
    {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok((desc.width as usize).div_ceil(unit) * (desc.height as usize).div_ceil(unit) * size)
}
fn texture_size(width: u32, height: u32, levels: u32, format: u32, cube: bool) -> Hr<usize> {
    if width == 0 || height == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    let full = 32 - width.max(height).leading_zeros();
    let levels = if levels == 0 { full } else { levels };
    if levels > full {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut bytes = 0usize;
    for level in 0..levels {
        let size = desc_bytes(ImageDesc {
            width: (width >> level).max(1),
            height: (height >> level).max(1),
            format,
            usage: 0,
            pool: 0,
            lockable: false,
        })?;
        bytes = bytes.checked_add(size).ok_or(D3DERR_OUTOFVIDEOMEMORY)?;
    }
    bytes
        .checked_mul(if cube { 6 } else { 1 })
        .ok_or(D3DERR_OUTOFVIDEOMEMORY)
}
fn decl_format(value: u8) -> Hr<VertexFormat> {
    match value {
        0 => Ok(VertexFormat::Float1),
        1 => Ok(VertexFormat::Float2),
        2 => Ok(VertexFormat::Float3),
        3 => Ok(VertexFormat::Float4),
        4 => Ok(VertexFormat::D3dColor),
        5 => Ok(VertexFormat::Ubyte4),
        8 => Ok(VertexFormat::Ubyte4N),
        9 => Ok(VertexFormat::Short2N),
        10 => Ok(VertexFormat::Short4N),
        _ => Err(D3DERR_NOTAVAILABLE),
    }
}
fn decl_usage(value: u8) -> Hr<Usage> {
    match value {
        0 => Ok(Usage::Position),
        1 => Ok(Usage::BlendWeight),
        2 => Ok(Usage::BlendIndices),
        3 => Ok(Usage::Normal),
        4 => Ok(Usage::PointSize),
        5 => Ok(Usage::TexCoord),
        6 => Ok(Usage::Tangent),
        7 => Ok(Usage::Binormal),
        8 => Ok(Usage::TessFactor),
        9 => Ok(Usage::PositionT),
        10 => Ok(Usage::Color),
        11 => Ok(Usage::Fog),
        12 => Ok(Usage::Depth),
        13 => Ok(Usage::Sample),
        _ => Err(D3DERR_INVALIDCALL),
    }
}
fn read_declaration(memory: &GuestMemory, address: u64) -> Hr<Vec<VertexDecl>> {
    let mut result: Vec<VertexDecl> = Vec::new();
    for n in 0..=64u64 {
        let raw: [u8; 8] = bytes(
            memory,
            address.checked_add(n * 8).ok_or(D3DERR_INVALIDCALL)?,
            8,
        )?
        .try_into()
        .unwrap();
        if raw == DECL_END {
            return if result.is_empty() {
                Err(D3DERR_INVALIDCALL)
            } else {
                Ok(result)
            };
        }
        if n == 64 {
            return Err(D3DERR_INVALIDCALL);
        }
        let stream = usize::from(u16::from_le_bytes([raw[0], raw[1]]));
        let offset = usize::from(u16::from_le_bytes([raw[2], raw[3]]));
        let format = decl_format(raw[4])?;
        let usage = decl_usage(raw[6])?;
        if stream >= 8
            || raw[5] != 0
            || raw[7] > 15
            || offset + format.size() > 2048
            || result.iter().any(|d| {
                d.usage == usage && d.usage_index == raw[7]
                    || d.stream == stream
                        && offset < d.offset + d.format.size()
                        && d.offset < offset + format.size()
            })
        {
            return Err(D3DERR_INVALIDCALL);
        }
        result.push(VertexDecl {
            stream,
            offset,
            format,
            usage,
            usage_index: raw[7],
            raw,
        });
    }
    Err(D3DERR_INVALIDCALL)
}
fn shader_tokens(memory: &GuestMemory, address: u64, stage: Stage) -> Hr<ShaderObject> {
    if address == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut tokens = Vec::new();
    for i in 0..MAX_WORDS {
        let Some(p) = address.checked_add((i as u64) * 4) else {
            break;
        };
        let Ok(token) = memory.read_u32(p) else {
            break;
        };
        tokens.push(token);
    }
    let (shader, consumed) = parse_prefix(&tokens).map_err(|_| D3DERR_INVALIDCALL)?;
    if shader.stage != stage {
        return Err(D3DERR_INVALIDCALL);
    }
    tokens.truncate(consumed);
    Ok(ShaderObject { shader, tokens })
}
fn full_rect(desc: ImageDesc) -> Rect {
    Rect {
        left: 0,
        top: 0,
        right: desc.width,
        bottom: desc.height,
    }
}
fn image_rect(desc: ImageDesc, rect: Option<Rect>) -> Hr<Rect> {
    let r = rect.unwrap_or_else(|| full_rect(desc));
    if r.left >= r.right || r.top >= r.bottom || r.right > desc.width || r.bottom > desc.height {
        Err(D3DERR_INVALIDCALL)
    } else {
        Ok(r)
    }
}
fn size(r: Rect) -> (u32, u32) {
    (r.right - r.left, r.bottom - r.top)
}
fn read_point(memory: &GuestMemory, p: u64) -> Hr<(u32, u32)> {
    if p == 0 {
        return Ok((0, 0));
    }
    let x = read32(memory, p)?;
    let y = read32(memory, p.checked_add(4).ok_or(D3DERR_INVALIDCALL)?)?;
    if x > i32::MAX as u32 || y > i32::MAX as u32 {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok((x, y))
}
fn raw_copy(
    source: &ImageRef,
    dest: &ImageRef,
    source_rect: Option<Rect>,
    dest_rect: Option<Rect>,
) -> Hr<()> {
    if Arc::ptr_eq(source, dest) {
        return Err(D3DERR_INVALIDCALL);
    }
    let s = source.lock().expect("D3D9 source");
    let mut d = dest.lock().expect("D3D9 destination");
    if s.locked()
        || d.locked()
        || s.desc.format != d.desc.format
        || depth_format(s.desc.format).is_some()
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let source = image_rect(s.desc, source_rect)?;
    let dest = image_rect(d.desc, dest_rect)?;
    if size(source) != size(dest) {
        return Err(D3DERR_INVALIDCALL);
    }
    let (unit, bpb) = match s.desc.format {
        DXT1 => (4, 8),
        DXT2 | DXT3 | DXT4 | DXT5 => (4, 16),
        A16B16G16R16F => (1, 8),
        _ => (1, 4),
    };
    for (r, desc) in [(source, s.desc), (dest, d.desc)] {
        if !r.left.is_multiple_of(unit)
            || !r.top.is_multiple_of(unit)
            || !r.right.is_multiple_of(unit) && r.right != desc.width
            || !r.bottom.is_multiple_of(unit) && r.bottom != desc.height
        {
            return Err(D3DERR_INVALIDCALL);
        }
    }
    let sp = s.desc.width.div_ceil(unit) as usize * bpb;
    let dp = d.desc.width.div_ceil(unit) as usize * bpb;
    let rows = (source.bottom - source.top).div_ceil(unit) as usize;
    let row_bytes = (source.right - source.left).div_ceil(unit) as usize * bpb;
    for row in 0..rows {
        let si = (source.top / unit) as usize * sp + (source.left / unit) as usize * bpb + row * sp;
        let di = (dest.top / unit) as usize * dp + (dest.left / unit) as usize * bpb + row * dp;
        d.bytes[di..di + row_bytes].copy_from_slice(&s.bytes[si..si + row_bytes]);
    }
    Ok(())
}
fn stretch(
    source: &ImageRef,
    dest: &ImageRef,
    sr: Option<Rect>,
    dr: Option<Rect>,
    filter: u32,
) -> Hr<()> {
    if Arc::ptr_eq(source, dest) || !matches!(filter, 0..=2) {
        return Err(D3DERR_INVALIDCALL);
    }
    let s = source.lock().expect("D3D9 source");
    let mut d = dest.lock().expect("D3D9 destination");
    if s.desc.pool != DEFAULT
        || d.desc.pool != DEFAULT
        || color_format(s.desc.format).is_none()
        || color_format(d.desc.format).is_none()
    {
        return Err(D3DERR_INVALIDCALL);
    }
    let sr = image_rect(s.desc, sr)?;
    let dr = image_rect(d.desc, dr)?;
    let (sw, sh) = size(sr);
    let (dw, dh) = size(dr);
    if filter == 0 && (sw, sh) != (dw, dh) {
        return Err(D3DERR_INVALIDCALL);
    }
    let source = s.colors()?;
    let mut dest = d.colors()?;
    let sample = |x: i64, y: i64| {
        let x = x.clamp(0, i64::from(sw) - 1) as u32 + sr.left;
        let y = y.clamp(0, i64::from(sh) - 1) as u32 + sr.top;
        source[(y * s.desc.width + x) as usize]
    };
    for y in 0..dh {
        for x in 0..dw {
            let fx = (f64::from(x) + 0.5) * f64::from(sw) / f64::from(dw) - 0.5;
            let fy = (f64::from(y) + 0.5) * f64::from(sh) / f64::from(dh) - 0.5;
            let color = if filter == 2 {
                let x0 = fx.floor();
                let y0 = fy.floor();
                let tx = (fx - x0) as f32;
                let ty = (fy - y0) as f32;
                let a = sample(x0 as i64, y0 as i64);
                let b = sample(x0 as i64 + 1, y0 as i64);
                let c = sample(x0 as i64, y0 as i64 + 1);
                let e = sample(x0 as i64 + 1, y0 as i64 + 1);
                std::array::from_fn(|n| {
                    (a[n] * (1. - tx) + b[n] * tx) * (1. - ty) + (c[n] * (1. - tx) + e[n] * tx) * ty
                })
            } else {
                sample(fx.round() as i64, fy.round() as i64)
            };
            dest[((dr.top + y) * d.desc.width + dr.left + x) as usize] = color;
        }
    }
    d.store_colors(&dest)
}
fn words(fields: &[u32]) -> Vec<u8> {
    fields
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}

impl D3d9 {
    fn ensure_capacity(&self, bytes: usize) -> Hr<()> {
        if self
            .resource_bytes
            .checked_add(bytes)
            .is_none_or(|n| n > MAX_TOTAL_BYTES)
            || self.allocated >= MAX_OBJECTS
        {
            Err(D3DERR_OUTOFVIDEOMEMORY)
        } else {
            Ok(())
        }
    }
    pub(super) fn resource_device_method(
        &mut self,
        id: u64,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
    ) -> Option<Hr<u64>> {
        let result = (|| -> Hr<u64> {
            let ex = self.device(id)?.ex;
            match method {
                "CreateVertexBuffer" | "CreateIndexBuffer" => {
                    let length = args.rdx as u32 as usize;
                    let usage = args.r8 as u32;
                    let format = args.r9 as u32;
                    let pool = word(args, memory, 4)?;
                    let out = arg(args, memory, 5)?;
                    prepare(memory, out, arg(args, memory, 6)?)?;
                    if pool == SCRATCH
                        || ex && pool == MANAGED
                        || method == "CreateIndexBuffer"
                            && (!matches!(format, INDEX16 | INDEX32)
                                || !length.is_multiple_of(if format == INDEX16 { 2 } else { 4 }))
                    {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    self.ensure_capacity(length)?;
                    let resource = Buffer::new(length, usage, format, pool)?;
                    let interface = if method == "CreateIndexBuffer" {
                        Interface::IndexBuffer
                    } else {
                        Interface::VertexBuffer
                    };
                    let object =
                        self.create(memory, interface, Kind::Buffer(resource), Some(id), 1)?;
                    ptr(memory, out, object)?;
                }
                "CreateTexture" | "CreateCubeTexture" => {
                    let cube = method == "CreateCubeTexture";
                    let width = args.rdx as u32;
                    let height = if cube { width } else { args.r8 as u32 };
                    let first = if cube { 2 } else { 3 };
                    let levels = word(args, memory, first)?;
                    let usage = word(args, memory, first + 1)?;
                    let format = word(args, memory, first + 2)?;
                    let pool = word(args, memory, first + 3)?;
                    let out = arg(args, memory, first + 4)?;
                    prepare(memory, out, arg(args, memory, first + 5)?)?;
                    if ex && pool == MANAGED {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    self.ensure_capacity(texture_size(width, height, levels, format, cube)?)?;
                    let resource =
                        TextureResource::new(width, height, levels, format, pool, usage, cube)?;
                    let object = self.create(
                        memory,
                        if cube {
                            Interface::CubeTexture
                        } else {
                            Interface::Texture
                        },
                        Kind::Texture(resource),
                        Some(id),
                        1,
                    )?;
                    ptr(memory, out, object)?;
                }
                "CreateRenderTarget"
                | "CreateRenderTargetEx"
                | "CreateDepthStencilSurface"
                | "CreateDepthStencilSurfaceEx"
                | "CreateOffscreenPlainSurface"
                | "CreateOffscreenPlainSurfaceEx" => {
                    let width = args.rdx as u32;
                    let height = args.r8 as u32;
                    let format = args.r9 as u32;
                    let offscreen = method.starts_with("CreateOffscreen");
                    let depth = method.starts_with("CreateDepth");
                    let extended = method.ends_with("Ex");
                    let (pool, usage, lockable, out, shared) = if offscreen {
                        let pool = word(args, memory, 4)?;
                        if !matches!(pool, DEFAULT | SYSTEMMEM | SCRATCH) || !texture_format(format)
                        {
                            return Err(D3DERR_INVALIDCALL);
                        }
                        (pool, 0, true, arg(args, memory, 5)?, arg(args, memory, 6)?)
                    } else {
                        let sample = word(args, memory, 4)?;
                        let quality = word(args, memory, 5)?;
                        let flag = word(args, memory, 6)?;
                        if sample != 0 || quality != 0 || flag > 1 {
                            return Err(D3DERR_NOTAVAILABLE);
                        }
                        if depth && depth_format(format).is_none()
                            || !depth && color_format(format).is_none()
                        {
                            return Err(D3DERR_INVALIDCALL);
                        }
                        (
                            DEFAULT,
                            if depth { DEPTHSTENCIL } else { RENDERTARGET },
                            !depth && flag == 1,
                            arg(args, memory, 7)?,
                            arg(args, memory, 8)?,
                        )
                    };
                    prepare(memory, out, shared)?;
                    if extended && (!ex || word(args, memory, if offscreen { 7 } else { 9 })? != 0)
                    {
                        return Err(D3DERR_NOTAVAILABLE);
                    }
                    let desc = ImageDesc {
                        width,
                        height,
                        format,
                        usage,
                        pool,
                        lockable,
                    };
                    self.ensure_capacity(desc_bytes(desc)?)?;
                    let object = self.create(
                        memory,
                        Interface::Surface,
                        Kind::Surface(Surface {
                            image: Image::new(desc)?,
                            container: None,
                            implicit: false,
                            owns_bytes: true,
                        }),
                        Some(id),
                        1,
                    )?;
                    ptr(memory, out, object)?;
                }
                "CreateVertexDeclaration" => {
                    let out = args.r8;
                    prepare(memory, out, 0)?;
                    let declaration = read_declaration(memory, args.rdx)?;
                    let object = self.create(
                        memory,
                        Interface::Declaration,
                        Kind::Declaration(declaration),
                        Some(id),
                        1,
                    )?;
                    ptr(memory, out, object)?;
                }
                "CreateVertexShader" | "CreatePixelShader" => {
                    let out = args.r8;
                    prepare(memory, out, 0)?;
                    let stage = if method == "CreateVertexShader" {
                        Stage::Vertex
                    } else {
                        Stage::Pixel
                    };
                    let shader = shader_tokens(memory, args.rdx, stage)?;
                    let object = self.create(
                        memory,
                        if stage == Stage::Vertex {
                            Interface::VertexShader
                        } else {
                            Interface::PixelShader
                        },
                        Kind::Shader(shader),
                        Some(id),
                        1,
                    )?;
                    ptr(memory, out, object)?;
                }
                "UpdateSurface" => {
                    let src = self.image(args.rdx, id)?;
                    let dst = self.image(args.r9, id)?;
                    let sr = rect(memory, args.r8)?;
                    let (x, y) = read_point(memory, arg(args, memory, 4)?)?;
                    let sd = src.lock().expect("D3D9 source").desc;
                    let dd = dst.lock().expect("D3D9 destination").desc;
                    if sd.pool != SYSTEMMEM || dd.pool != DEFAULT {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let sr = image_rect(sd, sr)?;
                    let (width, height) = size(sr);
                    let dr = Rect {
                        left: x,
                        top: y,
                        right: x.checked_add(width).ok_or(D3DERR_INVALIDCALL)?,
                        bottom: y.checked_add(height).ok_or(D3DERR_INVALIDCALL)?,
                    };
                    raw_copy(&src, &dst, Some(sr), Some(dr))?;
                }
                "GetRenderTargetData" => {
                    let src = self.image(args.rdx, id)?;
                    let dst = self.image(args.r8, id)?;
                    let sd = src.lock().expect("D3D9 source").desc;
                    let dd = dst.lock().expect("D3D9 destination").desc;
                    if sd.usage & RENDERTARGET == 0
                        || sd.pool != DEFAULT
                        || dd.pool != SYSTEMMEM
                        || sd.width != dd.width
                        || sd.height != dd.height
                        || sd.format != dd.format
                    {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    raw_copy(&src, &dst, None, None)?;
                }
                "UpdateTexture" => {
                    let src = self.object(args.rdx)?;
                    let dst = self.object(args.r8)?;
                    if src.owner != Some(id)
                        || dst.owner != Some(id)
                        || src.interface != dst.interface
                    {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let (Kind::Texture(src), Kind::Texture(dst)) = (&src.kind, &dst.kind) else {
                        return Err(D3DERR_INVALIDCALL);
                    };
                    if src.pool != SYSTEMMEM
                        || dst.pool != DEFAULT
                        || src.format != dst.format
                        || src.faces.len() != dst.faces.len()
                    {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let mut copies = Vec::new();
                    for (sf, df) in src.faces.iter().zip(&dst.faces) {
                        if sf.len() < df.len() {
                            return Err(D3DERR_INVALIDCALL);
                        }
                        for (s, d) in sf[sf.len() - df.len()..].iter().zip(df) {
                            let sg = s.lock().expect("D3D9 source");
                            let dg = d.lock().expect("D3D9 destination");
                            if sg.locked()
                                || dg.locked()
                                || sg.desc.width != dg.desc.width
                                || sg.desc.height != dg.desc.height
                                || sg.bytes.len() != dg.bytes.len()
                            {
                                return Err(D3DERR_INVALIDCALL);
                            }
                            copies.push((Arc::clone(d), sg.bytes.clone()));
                        }
                    }
                    for (d, bytes) in copies {
                        d.lock()
                            .expect("D3D9 destination")
                            .bytes
                            .copy_from_slice(&bytes);
                    }
                }
                "StretchRect" => {
                    let src = self.image(args.rdx, id)?;
                    let dst = self.image(args.r9, id)?;
                    let sr = rect(memory, args.r8)?;
                    let dr = rect(memory, arg(args, memory, 4)?)?;
                    stretch(&src, &dst, sr, dr, word(args, memory, 5)?)?;
                }
                "ColorFill" => {
                    let dst = self.image(args.rdx, id)?;
                    let mut dst = dst.lock().expect("D3D9 surface");
                    if dst.desc.pool != DEFAULT || color_format(dst.desc.format).is_none() {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let rect = image_rect(dst.desc, rect(memory, args.r8)?)?;
                    let mut colors = dst.colors()?;
                    let value = argb(args.r9 as u32);
                    for y in rect.top..rect.bottom {
                        let row = y * dst.desc.width;
                        colors[(row + rect.left) as usize..(row + rect.right) as usize].fill(value);
                    }
                    dst.store_colors(&colors)?;
                }
                _ => return Err(E_NOTIMPL),
            }
            Ok(S_OK)
        })();
        if matches!(
            method,
            "CreateVertexBuffer"
                | "CreateIndexBuffer"
                | "CreateTexture"
                | "CreateCubeTexture"
                | "CreateRenderTarget"
                | "CreateRenderTargetEx"
                | "CreateDepthStencilSurface"
                | "CreateDepthStencilSurfaceEx"
                | "CreateOffscreenPlainSurface"
                | "CreateOffscreenPlainSurfaceEx"
                | "CreateVertexDeclaration"
                | "CreateVertexShader"
                | "CreatePixelShader"
                | "UpdateSurface"
                | "UpdateTexture"
                | "GetRenderTargetData"
                | "StretchRect"
                | "ColorFill"
        ) {
            Some(result)
        } else {
            None
        }
    }

    pub(super) fn child_method(
        &mut self,
        state: &ServicesState,
        id: u64,
        interface: Interface,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
    ) -> Hr<u64> {
        let owner = self.object(id)?.owner.ok_or(D3DERR_INVALIDCALL)?;
        if method == "GetDevice" {
            return self.return_ref(memory, args.rdx, Some(owner));
        }
        if interface == Interface::StateBlock {
            return self.block_method(id, method, args, memory);
        }
        if interface == Interface::Query {
            return self.query_method(state, id, method, args, memory);
        }
        let resource = matches!(
            interface,
            Interface::Surface
                | Interface::VertexBuffer
                | Interface::IndexBuffer
                | Interface::Texture
                | Interface::CubeTexture
        );
        if resource {
            match method {
                "GetType" => {
                    return Ok(match interface {
                        Interface::Surface => 1,
                        Interface::Texture => 3,
                        Interface::CubeTexture => 5,
                        Interface::VertexBuffer => 6,
                        Interface::IndexBuffer => 7,
                        _ => return Err(D3DERR_INVALIDCALL),
                    });
                }
                "SetPriority" => {
                    let object = self.object_mut(id)?;
                    let old = object.priority;
                    object.priority = args.rdx as u32;
                    return Ok(u64::from(old));
                }
                "GetPriority" => return Ok(u64::from(self.object(id)?.priority)),
                "PreLoad" => return Ok(S_OK),
                "SetPrivateData" => {
                    let key: [u8; 16] = bytes(memory, args.rdx, 16)?.try_into().unwrap();
                    let size = args.r9 as u32 as usize;
                    let flags = word(args, memory, 4)?;
                    if flags != 0 || size > MAX_PRIVATE_DATA {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let value = bytes(memory, args.r8, size)?;
                    let object = self.object_mut(id)?;
                    if object.private_data.len() >= 16 && !object.private_data.contains_key(&key) {
                        return Err(D3DERR_OUTOFVIDEOMEMORY);
                    }
                    object.private_data.insert(key, value);
                    return Ok(S_OK);
                }
                "GetPrivateData" => {
                    let key: [u8; 16] = bytes(memory, args.rdx, 16)?.try_into().unwrap();
                    let value = self
                        .object(id)?
                        .private_data
                        .get(&key)
                        .ok_or(D3DERR_NOTFOUND)?;
                    let provided = read32(memory, args.r9)? as usize;
                    if !memory.can_write(args.r9, 4) {
                        return Err(E_POINTER);
                    }
                    dword(memory, args.r9, value.len() as u32)?;
                    if args.r8 == 0 || provided < value.len() {
                        return Err(MORE_DATA);
                    }
                    put(memory, args.r8, value)?;
                    return Ok(S_OK);
                }
                "FreePrivateData" => {
                    let key: [u8; 16] = bytes(memory, args.rdx, 16)?.try_into().unwrap();
                    self.object_mut(id)?
                        .private_data
                        .remove(&key)
                        .ok_or(D3DERR_NOTFOUND)?;
                    return Ok(S_OK);
                }
                _ => {}
            }
        }
        match interface {
            Interface::VertexBuffer | Interface::IndexBuffer => match method {
                "Lock" => {
                    let heap = self.heap(memory)?;
                    let flags = word(args, memory, 4)?;
                    let Kind::Buffer(buffer) = &mut self.object_mut(id)?.kind else {
                        return Err(D3DERR_INVALIDCALL);
                    };
                    buffer.lock(
                        memory,
                        heap,
                        args.rdx as u32 as usize,
                        args.r8 as u32 as usize,
                        flags,
                        args.r9,
                    )?;
                }
                "Unlock" => {
                    let Kind::Buffer(buffer) = &mut self.object_mut(id)?.kind else {
                        return Err(D3DERR_INVALIDCALL);
                    };
                    buffer.unlock(memory)?;
                }
                "GetDesc" => {
                    let Kind::Buffer(buffer) = &self.object(id)?.kind else {
                        return Err(D3DERR_INVALIDCALL);
                    };
                    let vertex = interface == Interface::VertexBuffer;
                    let mut fields = vec![
                        if vertex { 100 } else { buffer.fvf_or_format },
                        if vertex { 6 } else { 7 },
                        buffer.usage,
                        buffer.pool,
                        buffer.bytes.len() as u32,
                    ];
                    if vertex {
                        fields.push(buffer.fvf_or_format);
                    }
                    put(memory, args.rdx, &words(&fields))?;
                }
                _ => return Err(E_NOTIMPL),
            },
            Interface::Surface => match method {
                "GetDesc" => {
                    let image = self.image(id, owner)?;
                    put(
                        memory,
                        args.rdx,
                        &image.lock().expect("D3D9 surface").desc.serialize(),
                    )?;
                }
                "LockRect" => {
                    let heap = self.heap(memory)?;
                    let image = self.image(id, owner)?;
                    let region = rect(memory, args.r8)?;
                    image.lock().expect("D3D9 surface").lock(
                        memory,
                        heap,
                        args.rdx,
                        region,
                        args.r9 as u32,
                    )?;
                }
                "UnlockRect" => {
                    let image = self.image(id, owner)?;
                    image.lock().expect("D3D9 surface").unlock(memory)?;
                }
                "GetContainer" => {
                    let Kind::Surface(surface) = &self.object(id)?.kind else {
                        return Err(D3DERR_INVALIDCALL);
                    };
                    let container = surface
                        .container
                        .or_else(|| (!surface.implicit).then_some(owner));
                    ptr(memory, args.r8, 0)?;
                    let container = container.ok_or(E_NOINTERFACE)?;
                    let iid: [u8; 16] = bytes(memory, args.rdx, 16)?.try_into().unwrap();
                    if !self.object(container)?.interface.supports(&iid) {
                        return Err(E_NOINTERFACE);
                    }
                    return self.return_ref(memory, args.r8, Some(container));
                }
                _ => return Err(E_NOTIMPL),
            },
            Interface::Texture | Interface::CubeTexture => {
                let cube = interface == Interface::CubeTexture;
                match method {
                    "SetLOD" => {
                        let Kind::Texture(texture) = &mut self.object_mut(id)?.kind else {
                            return Err(D3DERR_INVALIDCALL);
                        };
                        if texture.pool != MANAGED {
                            return Ok(0);
                        }
                        let previous = texture.lod;
                        texture.lod = (args.rdx as u32).min((texture.faces[0].len() - 1) as u32);
                        return Ok(u64::from(previous));
                    }
                    "GetLOD" => {
                        let Kind::Texture(texture) = &self.object(id)?.kind else {
                            return Err(D3DERR_INVALIDCALL);
                        };
                        return Ok(u64::from(texture.lod));
                    }
                    "GetLevelCount" => {
                        let Kind::Texture(texture) = &self.object(id)?.kind else {
                            return Err(D3DERR_INVALIDCALL);
                        };
                        return Ok(texture.faces[0].len() as u64);
                    }
                    "GetLevelDesc" => {
                        let Kind::Texture(texture) = &self.object(id)?.kind else {
                            return Err(D3DERR_INVALIDCALL);
                        };
                        let image = texture.image(0, args.rdx as u32 as usize)?;
                        put(
                            memory,
                            args.r8,
                            &image.lock().expect("D3D9 surface").desc.serialize(),
                        )?;
                    }
                    "GetSurfaceLevel" | "GetCubeMapSurface" => {
                        let (face, level, out) = if cube {
                            (args.rdx as u32 as usize, args.r8 as u32 as usize, args.r9)
                        } else {
                            (0, args.rdx as u32 as usize, args.r8)
                        };
                        prepare(memory, out, 0)?;
                        let Kind::Texture(texture) = &self.object(id)?.kind else {
                            return Err(D3DERR_INVALIDCALL);
                        };
                        let image = texture.image(face, level)?;
                        let existing = self.objects.iter().find_map(|(&object_id, object)| {
                            match &object.kind {
                                Kind::Surface(s)
                                    if s.container == Some(id) && Arc::ptr_eq(&s.image, &image) =>
                                {
                                    Some(object_id)
                                }
                                _ => None,
                            }
                        });
                        if let Some(existing) = existing {
                            return self.return_ref(memory, out, Some(existing));
                        }
                        let surface = self.create(
                            memory,
                            Interface::Surface,
                            Kind::Surface(Surface {
                                image,
                                container: Some(id),
                                implicit: false,
                                owns_bytes: false,
                            }),
                            Some(owner),
                            1,
                        )?;
                        ptr(memory, out, surface)?;
                    }
                    "LockRect" => {
                        let heap = self.heap(memory)?;
                        let (face, level, out, rectptr, flags) = if cube {
                            (
                                args.rdx as u32 as usize,
                                args.r8 as u32 as usize,
                                args.r9,
                                arg(args, memory, 4)?,
                                word(args, memory, 5)?,
                            )
                        } else {
                            (
                                0,
                                args.rdx as u32 as usize,
                                args.r8,
                                args.r9,
                                word(args, memory, 4)?,
                            )
                        };
                        let Kind::Texture(texture) = &self.object(id)?.kind else {
                            return Err(D3DERR_INVALIDCALL);
                        };
                        let image = texture.image(face, level)?;
                        let region = rect(memory, rectptr)?;
                        image
                            .lock()
                            .expect("D3D9 surface")
                            .lock(memory, heap, out, region, flags)?;
                    }
                    "UnlockRect" => {
                        let (face, level) = if cube {
                            (args.rdx as u32 as usize, args.r8 as u32 as usize)
                        } else {
                            (0, args.rdx as u32 as usize)
                        };
                        let Kind::Texture(texture) = &self.object(id)?.kind else {
                            return Err(D3DERR_INVALIDCALL);
                        };
                        texture
                            .image(face, level)?
                            .lock()
                            .expect("D3D9 surface")
                            .unlock(memory)?;
                    }
                    _ => return Err(E_NOTIMPL),
                }
            }
            Interface::Declaration => match method {
                "GetDeclaration" => {
                    let Kind::Declaration(declaration) = &self.object(id)?.kind else {
                        return Err(D3DERR_INVALIDCALL);
                    };
                    let count = declaration.len() + 1;
                    if args.r8 == 0 || !memory.can_write(args.r8, 4) {
                        return Err(E_POINTER);
                    }
                    if args.rdx != 0 && (read32(memory, args.r8)? as usize) < count {
                        dword(memory, args.r8, count as u32)?;
                        return Err(MORE_DATA);
                    }
                    if args.rdx != 0 {
                        let data: Vec<_> = declaration
                            .iter()
                            .flat_map(|d| d.raw)
                            .chain(DECL_END)
                            .collect();
                        put(memory, args.rdx, &data)?;
                    }
                    dword(memory, args.r8, count as u32)?;
                }
                _ => return Err(E_NOTIMPL),
            },
            Interface::VertexShader | Interface::PixelShader => match method {
                "GetFunction" => {
                    let Kind::Shader(shader) = &self.object(id)?.kind else {
                        return Err(D3DERR_INVALIDCALL);
                    };
                    let len = shader.tokens.len() * 4;
                    if args.r8 == 0 || !memory.can_write(args.r8, 4) {
                        return Err(E_POINTER);
                    }
                    if args.rdx != 0 && (read32(memory, args.r8)? as usize) < len {
                        dword(memory, args.r8, len as u32)?;
                        return Err(MORE_DATA);
                    }
                    if args.rdx != 0 {
                        put(memory, args.rdx, &words(&shader.tokens))?;
                    }
                    dword(memory, args.r8, len as u32)?;
                }
                _ => return Err(E_NOTIMPL),
            },
            _ => return Err(E_NOTIMPL),
        }
        Ok(S_OK)
    }
}
