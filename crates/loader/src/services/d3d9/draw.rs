// SPDX-License-Identifier: GPL-3.0-or-later
//! Validated draw snapshots and independent CPU/native readback comparison.
use super::*;
use resources::*;
use xenora_d3d9::bytecode::{RegisterKind, Stage};
use xenora_d3d9::ffp;
use xenora_d3d9::raster::*;

const MAX_EXPANDED: usize = 16384;
const MAX_PRIMITIVES: usize = MAX_EXPANDED / 3;

fn vertex_count(topology: u32, primitives: usize) -> Hr<usize> {
    if primitives > MAX_PRIMITIVES {
        return Err(D3DERR_INVALIDCALL);
    }
    match topology {
        4 => Ok(primitives * 3),
        5 | 6 => Ok(if primitives == 0 { 0 } else { primitives + 2 }),
        _ => Err(D3DERR_NOTAVAILABLE),
    }
}
fn triangle_list(topology: u32, indices: &[u32]) -> Hr<Vec<u32>> {
    if indices.is_empty() {
        return Ok(Vec::new());
    }
    let result = match topology {
        4 => indices.to_vec(),
        5 => indices
            .windows(3)
            .enumerate()
            .flat_map(|(i, w)| {
                if i % 2 == 0 {
                    [w[0], w[1], w[2]]
                } else {
                    [w[1], w[0], w[2]]
                }
            })
            .collect(),
        6 => indices[1..]
            .windows(2)
            .flat_map(|w| [indices[0], w[0], w[1]])
            .collect(),
        _ => return Err(D3DERR_INVALIDCALL),
    };
    Ok(result)
}
fn read_indices(
    raw: &[u8],
    format: u32,
    start: usize,
    count: usize,
    min: u32,
    num: u32,
    base: i32,
) -> Hr<Vec<u32>> {
    let width = match format {
        INDEX16 => 2,
        INDEX32 => 4,
        _ => return Err(D3DERR_INVALIDCALL),
    };
    let end = start
        .checked_add(count)
        .and_then(|n| n.checked_mul(width))
        .ok_or(D3DERR_INVALIDCALL)?;
    let begin = start.checked_mul(width).ok_or(D3DERR_INVALIDCALL)?;
    let end_index = min.checked_add(num).ok_or(D3DERR_INVALIDCALL)?;
    let data = raw.get(begin..end).ok_or(D3DERR_INVALIDCALL)?;
    data.chunks_exact(width)
        .map(|b| {
            let i = if width == 2 {
                u32::from(u16::from_le_bytes(b.try_into().unwrap()))
            } else {
                u32::from_le_bytes(b.try_into().unwrap())
            };
            if i < min || i >= end_index {
                return Err(D3DERR_INVALIDCALL);
            }
            u32::try_from(i64::from(i) + i64::from(base)).map_err(|_| D3DERR_INVALIDCALL)
        })
        .collect()
}

struct InputData {
    indices: Vec<u32>,
    topology: u32,
    immediate: Option<(Vec<u8>, usize)>,
    indexed: bool,
    index_width: u8,
}

impl D3d9 {
    fn shader(&self, id: u64) -> Hr<&Shader> {
        match &self.object(id)?.kind {
            Kind::Shader(s) => Ok(&s.shader),
            _ => Err(D3DERR_INVALIDCALL),
        }
    }
    fn vertex_elements(&self, pipe: &Pipeline, shader: &Shader) -> Hr<Vec<VertexElement>> {
        let layout = if let Some(decl) = pipe.declaration {
            let Kind::Declaration(elements) = &self.object(decl)?.kind else {
                return Err(D3DERR_INVALIDCALL);
            };
            elements
                .iter()
                .enumerate()
                .map(|(register, e)| {
                    (
                        VertexElement {
                            stream: e.stream,
                            offset: e.offset,
                            format: e.format,
                            register,
                        },
                        e.usage,
                        e.usage_index,
                    )
                })
                .collect()
        } else {
            ffp::fvf_semantics(pipe.fvf).map_err(|_| D3DERR_INVALIDCALL)?
        };
        let mut result = Vec::new();
        for declaration in &shader.declarations {
            if declaration.register.kind != RegisterKind::Input {
                continue;
            }
            let (element, _, _) = layout
                .iter()
                .find(|(_, usage, index)| {
                    *usage == declaration.usage && *index == declaration.index
                })
                .ok_or(D3DERR_INVALIDCALL)?;
            let mut element = *element;
            element.register = declaration.register.index as usize;
            result.push(element);
        }
        if result.is_empty() {
            // SM1 has the original fixed input-register sequence.
            if shader.major != 1 {
                return Err(D3DERR_INVALIDCALL);
            }
            result.extend(layout.into_iter().map(|(e, _, _)| e));
        }
        Ok(result)
    }
    fn build_scene(
        &self,
        id: u64,
        input: &InputData,
    ) -> Hr<(Scene, Vec<ImageRef>, Option<ImageRef>)> {
        let device = self.device(id)?;
        let pipe = &device.pipeline;
        let (vertex, vc, pixel, pc) = match (pipe.vertex, pipe.pixel) {
            (Some(v), Some(p)) => (
                self.shader(v)?.clone(),
                pipe.vs_constants.clone(),
                self.shader(p)?.clone(),
                pipe.ps_constants.clone(),
            ),
            (None, None) => ffp::synthesize(&pipe.ffp()?).map_err(|_| D3DERR_INVALIDCALL)?,
            (Some(v), None) => {
                let (_, _, p, c) = ffp::synthesize(&pipe.ffp()?).map_err(|_| D3DERR_INVALIDCALL)?;
                (self.shader(v)?.clone(), pipe.vs_constants.clone(), p, c)
            }
            (None, Some(p)) => {
                let (v, c, _, _) = ffp::synthesize(&pipe.ffp()?).map_err(|_| D3DERR_INVALIDCALL)?;
                (v, c, self.shader(p)?.clone(), pipe.ps_constants.clone())
            }
        };
        if vertex.stage != Stage::Vertex || pixel.stage != Stage::Pixel {
            return Err(D3DERR_INVALIDCALL);
        }
        let elements = self.vertex_elements(pipe, &vertex)?;
        let mut streams = Vec::with_capacity(8);
        let instances;
        if let Some((data, stride)) = &input.immediate {
            if elements.iter().any(|e| e.stream != 0) {
                return Err(D3DERR_INVALIDCALL);
            }
            streams.push(VertexStream {
                bytes: data,
                offset: 0,
                stride: *stride,
                instance_step: None,
            });
            instances = 1;
        } else {
            let frequency = pipe.streams[0].frequency;
            instances = if frequency & 0x40000000 != 0 {
                if !input.indexed {
                    return Err(D3DERR_INVALIDCALL);
                }
                (frequency & 0x3fffffff) as usize
            } else {
                1
            };
            for (n, stream) in pipe.streams.iter().enumerate() {
                let instance_step = if stream.frequency & 0x80000000 != 0 {
                    if n == 0 || frequency & 0x40000000 == 0 {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    Some((stream.frequency & 0x3fffffff) as usize)
                } else {
                    None
                };
                let data = if let Some(buffer) = stream.buffer {
                    let Kind::Buffer(b) = &self.object(buffer)?.kind else {
                        return Err(D3DERR_INVALIDCALL);
                    };
                    if b.locked() {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    b.bytes.as_slice()
                } else {
                    &[]
                };
                streams.push(VertexStream {
                    bytes: data,
                    offset: stream.offset,
                    stride: stream.stride,
                    instance_step,
                });
            }
        }
        let indices = triangle_list(input.topology, &input.indices)?;
        if indices
            .len()
            .checked_mul(instances)
            .is_none_or(|n| n > MAX_EXPANDED)
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let (vertices, expanded_indices) = expand_inputs(&elements, &streams, &indices, instances)
            .map_err(|_| D3DERR_INVALIDCALL)?;
        // Keep independent raw streams for the native Metal vertex descriptor.
        // Copy only the addressed stream prefix and retain actual source index width.
        let highest = indices.iter().copied().max().unwrap_or(0) as usize;
        let mut owned = Vec::with_capacity(streams.len());
        for (i, stream) in streams.iter().enumerate() {
            let used = elements.iter().any(|element| element.stream == i);
            let last = stream
                .instance_step
                .map_or(highest, |step| (instances - 1) / step);
            let end = if used {
                stream
                    .offset
                    .checked_add(
                        (last + 1)
                            .checked_mul(stream.stride)
                            .ok_or(D3DERR_INVALIDCALL)?,
                    )
                    .ok_or(D3DERR_INVALIDCALL)?
                    .min(stream.bytes.len())
            } else {
                0
            };
            owned.push(OwnedVertexStream {
                bytes: stream.bytes[..end].to_vec(),
                offset: stream.offset,
                stride: stream.stride,
                instance_step: stream.instance_step,
            });
        }
        let index_width = if input.index_width == 2 && highest <= usize::from(u16::MAX) {
            2
        } else {
            4
        };
        let geometry = Geometry {
            elements,
            streams: owned,
            indices,
            instances,
            index_width,
        };

        let mut targets = Vec::new();
        let mut gap = false;
        for handle in device.targets {
            match handle {
                Some(h) if !gap => targets.push(self.image(h, id)?),
                Some(_) => return Err(D3DERR_INVALIDCALL),
                None => gap = true,
            }
        }
        let (width, height) = {
            let first = targets
                .first()
                .ok_or(D3DERR_INVALIDCALL)?
                .lock()
                .expect("surface");
            (first.desc.width, first.desc.height)
        };
        let mut fb =
            Framebuffer::new(width, height, targets.len()).map_err(|_| D3DERR_INVALIDCALL)?;
        for (i, image) in targets.iter().enumerate() {
            if targets[..i].iter().any(|other| Arc::ptr_eq(other, image)) {
                return Err(D3DERR_INVALIDCALL);
            }
            let image = image.lock().expect("surface");
            if image.desc.width != width
                || image.desc.height != height
                || image.desc.usage & RENDERTARGET == 0
            {
                return Err(D3DERR_INVALIDCALL);
            }
            fb.color_formats[i] = color_format(image.desc.format).ok_or(D3DERR_INVALIDCALL)?;
            fb.colors[i] = image.colors()?;
        }
        let depth = device.depth.map(|d| self.image(d, id)).transpose()?;
        if let Some(image) = &depth {
            let image = image.lock().expect("surface");
            if image.desc.width != width
                || image.desc.height != height
                || image.desc.usage & DEPTHSTENCIL == 0
            {
                return Err(D3DERR_INVALIDCALL);
            }
            fb.depth_format = depth_format(image.desc.format).ok_or(D3DERR_INVALIDCALL)?;
            (fb.depth, fb.stencil) = image.depth()?;
        }
        let raster = pipe.raster(depth.is_some())?;
        if raster.stencil.is_some() && fb.depth_format != DepthFormat::D24S8 {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut textures = Vec::with_capacity(20);
        for h in pipe.textures {
            let texture = if let Some(h) = h {
                let Kind::Texture(t) = &self.object(h)?.kind else {
                    return Err(D3DERR_INVALIDCALL);
                };
                if t.faces
                    .iter()
                    .flatten()
                    .any(|image| targets.iter().any(|target| Arc::ptr_eq(target, image)))
                {
                    return Err(D3DERR_INVALIDCALL);
                }
                Some(t.decoded()?)
            } else {
                None
            };
            textures.push(texture);
        }
        let vertex_textures = textures.split_off(16);
        let scene = Scene {
            framebuffer: fb,
            draw: Draw {
                geometry: Some(geometry),
                vertices,
                indices: expanded_indices,
                topology: Topology::TriangleList,
                vertex,
                pixel,
                vertex_constants: vc,
                pixel_constants: pc,
                textures,
                samplers: pipe.sampling(false)?,
                vertex_textures,
                vertex_samplers: pipe.sampling(true)?,
                state: raster,
            },
        };
        Ok((scene, targets, depth))
    }

    fn execute_draw(&mut self, id: u64, input: &InputData) -> Hr<u64> {
        let device = self.device(id)?;
        if !device.in_scene || device.recording.is_some() {
            return Err(D3DERR_INVALIDCALL);
        }
        if input.indices.is_empty() {
            return Ok(S_OK);
        }
        let (scene, targets, depth) = self.build_scene(id, input)?;
        let expected = render(&scene).map_err(|e| {
            eprintln!("D3D9 CPU validation: {e}");
            D3DERR_INVALIDCALL
        })?;
        let output = if let Some(backend) = &self.backend {
            let actual = backend(&scene).map_err(|e| {
                eprintln!("D3D9 native Metal: {e}");
                D3DERR_NOTAVAILABLE
            })?;
            if !matching(&actual, &expected) {
                let first = actual
                    .colors
                    .iter()
                    .zip(&expected.colors)
                    .enumerate()
                    .find_map(|(attachment, (a, b))| {
                        a.iter()
                            .zip(b)
                            .position(|(x, y)| x != y)
                            .map(|i| (attachment, i, a[i], b[i]))
                    });
                eprintln!(
                    "D3D9 native/reference mismatch: target={first:?}, samples native={} reference={}, depth equal={}, stencil equal={}",
                    actual.samples_passed,
                    expected.samples_passed,
                    actual.depth == expected.depth,
                    actual.stencil == expected.stencil
                );
                return Err(D3DERR_NOTAVAILABLE);
            }
            actual
        } else {
            expected
        };
        // All attachment writes follow successful reference and native validation.
        // Guest resource locks cannot change while the service mutex is held.
        for (image, colors) in targets.iter().zip(&output.colors) {
            image.lock().expect("surface").store_colors(colors)?;
        }
        if let Some(image) = depth {
            image
                .lock()
                .expect("surface")
                .store_depth(&output.depth, &output.stencil)?;
        }
        let native = self.backend.is_some();
        let device = self.device_mut(id)?;
        device.samples = device
            .samples
            .checked_add(output.samples_passed)
            .ok_or(D3DERR_OUTOFVIDEOMEMORY)?;
        device.draws = device.draws.saturating_add(1);
        self.diagnostics.reference_draws = self.diagnostics.reference_draws.saturating_add(1);
        if native {
            self.diagnostics.native_draws = self.diagnostics.native_draws.saturating_add(1);
        }
        Ok(S_OK)
    }

    pub(super) fn draw_method(
        &mut self,
        id: u64,
        method: &str,
        a: &Win64Args,
        m: &mut GuestMemory,
    ) -> Option<Hr<u64>> {
        let result = (|| {
            let topology = a.rdx as u32;
            let data = match method {
                "DrawPrimitive" => {
                    let start = a.r8 as u32;
                    let count = vertex_count(topology, a.r9 as u32 as usize)?;
                    let end = start.checked_add(count as u32).ok_or(D3DERR_INVALIDCALL)?;
                    InputData {
                        indices: (start..end).collect(),
                        topology,
                        immediate: None,
                        indexed: false,
                        index_width: 4,
                    }
                }
                "DrawIndexedPrimitive" => {
                    let base = a.r8 as u32 as i32;
                    let min = a.r9 as u32;
                    let num = arg(a, m, 4)? as u32;
                    let start = arg(a, m, 5)? as u32 as usize;
                    let count = vertex_count(topology, arg(a, m, 6)? as u32 as usize)?;
                    let ib = self
                        .device(id)?
                        .pipeline
                        .indices
                        .ok_or(D3DERR_INVALIDCALL)?;
                    let Kind::Buffer(b) = &self.object(ib)?.kind else {
                        return Err(D3DERR_INVALIDCALL);
                    };
                    if b.locked() {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let indices =
                        read_indices(&b.bytes, b.fvf_or_format, start, count, min, num, base)?;
                    InputData {
                        indices,
                        topology,
                        immediate: None,
                        indexed: true,
                        index_width: if b.fvf_or_format == INDEX16 { 2 } else { 4 },
                    }
                }
                "DrawPrimitiveUP" => {
                    let count = vertex_count(topology, a.r8 as u32 as usize)?;
                    let stride = arg(a, m, 4)? as u32 as usize;
                    if stride == 0 || stride > 2048 {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let data = bytes(
                        m,
                        a.r9,
                        count.checked_mul(stride).ok_or(D3DERR_INVALIDCALL)?,
                    )?;
                    InputData {
                        indices: (0..count as u32).collect(),
                        topology,
                        immediate: Some((data, stride)),
                        indexed: false,
                        index_width: 4,
                    }
                }
                "DrawIndexedPrimitiveUP" => {
                    let min = a.r8 as u32;
                    let num = a.r9 as u32;
                    let count = vertex_count(topology, arg(a, m, 4)? as u32 as usize)?;
                    let format = arg(a, m, 6)? as u32;
                    let size = match format {
                        INDEX16 => 2,
                        INDEX32 => 4,
                        _ => return Err(D3DERR_INVALIDCALL),
                    };
                    let raw = bytes(m, arg(a, m, 5)?, count * size)?;
                    let indices = read_indices(&raw, format, 0, count, min, num, 0)?;
                    let stride = arg(a, m, 8)? as u32 as usize;
                    if stride == 0 || stride > 2048 {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    let end = min.checked_add(num).ok_or(D3DERR_INVALIDCALL)?;
                    let data = bytes(
                        m,
                        arg(a, m, 7)?,
                        (end as usize)
                            .checked_mul(stride)
                            .ok_or(D3DERR_INVALIDCALL)?,
                    )?;
                    InputData {
                        indices,
                        topology,
                        immediate: Some((data, stride)),
                        indexed: true,
                        index_width: size as u8,
                    }
                }
                _ => return Err(E_NOTIMPL),
            };
            let result = self.execute_draw(id, &data);
            if result.is_ok() && data.immediate.is_some() {
                let p = &mut self.device_mut(id)?.pipeline;
                p.streams[0] = state::Stream::default();
                if data.indexed {
                    p.indices = None;
                }
            }
            result
        })();
        (result != Err(E_NOTIMPL)).then_some(result)
    }

    pub(super) fn clear(&mut self, id: u64, args: &Win64Args, memory: &GuestMemory) -> Hr<u64> {
        let count = args.rdx as u32 as usize;
        let flags = args.r9 as u32;
        let color = arg(args, memory, 4)? as u32;
        let depth_value = f32::from_bits(arg(args, memory, 5)? as u32);
        let stencil = arg(args, memory, 6)? as u32;
        if flags == 0
            || flags & !7 != 0
            || count > 64
            || flags & 2 != 0 && !(0.0..=1.0).contains(&depth_value)
            || flags & 4 != 0 && stencil > 255
        {
            return Err(D3DERR_INVALIDCALL);
        }
        let d = self.device(id)?;
        if d.recording.is_some() {
            return Err(D3DERR_INVALIDCALL);
        }
        let vp = d.pipeline.viewport;
        let vp_rect = Rect {
            left: vp.x,
            top: vp.y,
            right: vp.x.checked_add(vp.width).ok_or(D3DERR_INVALIDCALL)?,
            bottom: vp.y.checked_add(vp.height).ok_or(D3DERR_INVALIDCALL)?,
        };
        let mut rects = Vec::new();
        if count == 0 {
            if args.r8 != 0 {
                return Err(D3DERR_INVALIDCALL);
            }
            rects.push(vp_rect);
        } else {
            for i in 0..count {
                let r = rect(
                    memory,
                    args.r8
                        .checked_add((i * 16) as u64)
                        .ok_or(D3DERR_INVALIDCALL)?,
                )?
                .ok_or(D3DERR_INVALIDCALL)?;
                let clipped = Rect {
                    left: r.left.max(vp_rect.left),
                    top: r.top.max(vp_rect.top),
                    right: r.right.min(vp_rect.right),
                    bottom: r.bottom.min(vp_rect.bottom),
                };
                if clipped.left < clipped.right && clipped.top < clipped.bottom {
                    rects.push(clipped);
                }
            }
        }
        let colors: Vec<ImageRef> = if flags & 1 != 0 {
            d.targets
                .iter()
                .flatten()
                .map(|h| self.image(*h, id))
                .collect::<Hr<_>>()?
        } else {
            Vec::new()
        };
        let depth = if flags & 6 != 0 {
            Some(self.image(d.depth.ok_or(D3DERR_INVALIDCALL)?, id)?)
        } else {
            None
        };
        let mut pending_colors = Vec::new();
        for image in &colors {
            let image = image.lock().expect("surface");
            let mut data = image.colors()?;
            for r in &rects {
                if r.right > image.desc.width || r.bottom > image.desc.height {
                    return Err(D3DERR_INVALIDCALL);
                }
                for y in r.top..r.bottom {
                    let start = (y * image.desc.width + r.left) as usize;
                    let stop = (y * image.desc.width + r.right) as usize;
                    data[start..stop].fill(argb(color));
                }
            }
            pending_colors.push(data);
        }
        let pending_depth = if let Some(image) = &depth {
            let image = image.lock().expect("surface");
            if flags & 4 != 0 && image.desc.format != D24S8 {
                return Err(D3DERR_INVALIDCALL);
            }
            let (mut depth, mut stencil_data) = image.depth()?;
            for r in &rects {
                if r.right > image.desc.width || r.bottom > image.desc.height {
                    return Err(D3DERR_INVALIDCALL);
                }
                for y in r.top..r.bottom {
                    let start = (y * image.desc.width + r.left) as usize;
                    let stop = (y * image.desc.width + r.right) as usize;
                    if flags & 2 != 0 {
                        depth[start..stop].fill(depth_value);
                    }
                    if flags & 4 != 0 {
                        stencil_data[start..stop].fill(stencil as u8);
                    }
                }
            }
            Some((depth, stencil_data))
        } else {
            None
        };
        for (image, data) in colors.iter().zip(pending_colors) {
            image.lock().expect("surface").store_colors(&data)?;
        }
        if let (Some(image), Some((depth, stencil))) = (depth, pending_depth) {
            image
                .lock()
                .expect("surface")
                .store_depth(&depth, &stencil)?;
        }
        Ok(S_OK)
    }
}

fn matching(a: &Framebuffer, b: &Framebuffer) -> bool {
    a.width == b.width
        && a.height == b.height
        && a.color_formats == b.color_formats
        && a.depth_format == b.depth_format
        && a.colors == b.colors
        && a.depth == b.depth
        && a.stencil == b.stencil
        && a.samples_passed == b.samples_passed
}
