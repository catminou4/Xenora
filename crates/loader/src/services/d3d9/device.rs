// SPDX-License-Identifier: GPL-3.0-or-later
//! Device and swap target lifetimes, scene boundaries and synchronous queries.
use super::*;
use resources::*;
use xenora_d3d9::raster::Viewport;

impl D3d9 {
    fn implicit_targets(
        &mut self,
        memory: &mut GuestMemory,
        id: u64,
        p: PresentParams,
    ) -> Hr<(u64, Option<u64>)> {
        let back = Image::new(ImageDesc {
            width: p.width,
            height: p.height,
            format: p.format,
            usage: RENDERTARGET,
            pool: DEFAULT,
            lockable: p.lockable_backbuffer,
        })?;
        let back = self.create(
            memory,
            Interface::Surface,
            Kind::Surface(Surface {
                image: back,
                container: None,
                implicit: true,
                owns_bytes: true,
            }),
            Some(id),
            0,
        )?;
        let depth = if let Some(format) = p.auto_depth {
            let image = Image::new(ImageDesc {
                width: p.width,
                height: p.height,
                format,
                usage: DEPTHSTENCIL,
                pool: DEFAULT,
                lockable: false,
            })?;
            Some(self.create(
                memory,
                Interface::Surface,
                Kind::Surface(Surface {
                    image,
                    container: None,
                    implicit: true,
                    owns_bytes: true,
                }),
                Some(id),
                0,
            )?)
        } else {
            None
        };
        Ok((back, depth))
    }

    pub(super) fn create_device(
        &mut self,
        state: &ServicesState,
        memory: &mut GuestMemory,
        request: CreateDeviceRequest,
    ) -> Hr<u64> {
        let CreateDeviceRequest {
            adapter,
            ex,
            focus,
            behavior,
            params,
            out,
        } = request;
        ptr(memory, out, 0)?;
        let p = adapter::parse_present(state, memory, focus, params, ex)?;
        if !memory.can_write(params, 64) {
            return Err(D3DERR_INVALIDCALL);
        }
        const DEVICE_FLAGS: u32 = 0x0000_0004
            | 0x0000_0008
            | 0x0000_0010
            | 0x0000_0020
            | 0x0000_0040
            | 0x0000_0080
            | 0x0000_0100;
        if behavior & !DEVICE_FLAGS != 0 || !matches!(behavior & 0xe0, 0x20 | 0x40 | 0x80) {
            return Err(D3DERR_INVALIDCALL);
        }
        let device = Device {
            adapter,
            ex,
            focus,
            behavior,
            params: p,
            backbuffer: 0,
            implicit_depth: None,
            targets: [None; 4],
            depth: None,
            pipeline: Pipeline::new(p.width, p.height, p.auto_depth.is_some()),
            recording: None,
            in_scene: false,
            not_reset: false,
            samples: 0,
            draws: 0,
            generation: 1,
            present_count: 0,
        };
        let id = self.create(
            memory,
            if ex {
                Interface::DeviceEx
            } else {
                Interface::Device
            },
            Kind::Device(Box::new(device)),
            None,
            1,
        )?;
        let (back, depth) = match self.implicit_targets(memory, id, p) {
            Ok(pair) => pair,
            Err(error) => {
                self.release(id)?;
                return Err(error);
            }
        };
        let d = self.device_mut(id)?;
        d.backbuffer = back;
        d.implicit_depth = depth;
        d.targets[0] = Some(back);
        d.depth = depth;
        ptr(memory, out, id)?;
        // Report normalized back-buffer defaults to the caller.
        dword(memory, params, p.width)?;
        dword(memory, params + 4, p.height)?;
        dword(memory, params + 8, p.format)?;
        dword(memory, params + 12, 1)?;
        Ok(S_OK)
    }

    fn reset(
        &mut self,
        state: &ServicesState,
        id: u64,
        params: u64,
        extended: bool,
        memory: &mut GuestMemory,
    ) -> Hr<u64> {
        let d = self.device(id)?;
        if d.in_scene || d.recording.is_some() || extended && !d.ex {
            return Err(D3DERR_INVALIDCALL);
        }
        let p = adapter::parse_present(state, memory, d.focus, params, d.ex)?;
        if !d.ex {
            for object in self
                .objects
                .values()
                .filter(|o| o.owner == Some(id) && o.public_refs != 0)
            {
                let invalid = match &object.kind {
                    Kind::Surface(s) => s.image.lock().expect("surface").desc.pool == DEFAULT,
                    Kind::Texture(t) => t.pool == DEFAULT,
                    Kind::Buffer(b) => b.pool == DEFAULT,
                    Kind::StateBlock(_) => true,
                    _ => false,
                };
                if invalid {
                    return Err(D3DERR_INVALIDCALL);
                }
            }
        }
        if !memory.can_write(params, 64) {
            return Err(D3DERR_INVALIDCALL);
        }
        let next = d.generation.checked_add(1).ok_or(D3DERR_OUTOFVIDEOMEMORY)?;
        let (back, depth) = self.implicit_targets(memory, id, p)?;
        let d = self.device_mut(id)?;
        let old_back = d.backbuffer;
        let old_depth = d.implicit_depth;
        if d.ex {
            if d.targets[0] == Some(old_back) {
                d.targets[0] = Some(back);
            }
            if d.depth == old_depth {
                d.depth = depth;
            }
            // Ex retains explicit bindings, viewport and pipeline state.
        } else {
            d.targets = [Some(back), None, None, None];
            d.depth = depth;
            d.pipeline = Pipeline::new(p.width, p.height, p.auto_depth.is_some());
        }
        d.backbuffer = back;
        d.implicit_depth = depth;
        d.params = p;
        d.generation = next;
        d.not_reset = false;
        // Windowed Reset and ResetEx clear the returned back-buffer fields.
        put(memory, params, &[0; 16])?;
        Ok(S_OK)
    }

    fn present(
        &mut self,
        state: &ServicesState,
        id: u64,
        args: &Win64Args,
        memory: &GuestMemory,
        extended: bool,
    ) -> Hr<u64> {
        let d = self.device(id)?;
        if d.in_scene
            || d.recording.is_some()
            || extended && !d.ex
            || args.rdx != 0
            || args.r8 != 0
            || arg(args, memory, 4)? != 0
        {
            return Err(D3DERR_INVALIDCALL);
        }
        if extended && arg(args, memory, 5)? & !1 != 0 {
            return Err(D3DERR_INVALIDCALL);
        }
        let window = if args.r9 == 0 { d.params.hwnd } else { args.r9 };
        if super::super::user32::dxgi_client_extent(state, window).is_none() {
            return Err(D3DERR_DEVICELOST);
        }
        let image = self.image(d.backbuffer, id)?;
        let image = image.lock().expect("surface");
        let (width, height) = (image.desc.width, image.desc.height);
        let pixels: Vec<u8> = image.colors()?.into_iter().flat_map(rgba8).collect();
        let draws = d.draws;
        let next = d
            .present_count
            .checked_add(1)
            .ok_or(D3DERR_OUTOFVIDEOMEMORY)?;
        let backend = if self.backend.is_some() {
            let presenter = self.presenter.as_ref().ok_or(D3DERR_NOTAVAILABLE)?;
            let actual = presenter(PresentRequest::Present {
                device: id,
                width,
                height,
                pixels: &pixels,
            })
            .map_err(|e| {
                eprintln!("D3D9 native present: {e}");
                D3DERR_NOTAVAILABLE
            })?
            .ok_or(D3DERR_NOTAVAILABLE)?;
            if actual != pixels {
                return Err(D3DERR_NOTAVAILABLE);
            }
            GraphicsBackendId::MetalNative
        } else {
            GraphicsBackendId::SoftwareReference
        };
        // Publish exactly the guest back buffer through the existing app capture.
        {
            let graphics = state.graphics.lock().expect("graphics state");
            let mut frame = graphics
                .last_presentation
                .lock()
                .expect("frame presentation");
            frame.width = width as usize;
            frame.height = height as usize;
            frame.pixels = pixels;
            frame.frame_index = frame
                .frame_index
                .checked_add(1)
                .ok_or(D3DERR_OUTOFVIDEOMEMORY)?;
            frame.draw_count = draws;
            frame.backend = Some(backend);
        }
        self.device_mut(id)?.present_count = next;
        self.diagnostics.presents = self.diagnostics.presents.saturating_add(1);
        Ok(S_OK)
    }

    pub(super) fn device_method(
        &mut self,
        state: &ServicesState,
        id: u64,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
        _cpu: &CpuState,
    ) -> Hr<u64> {
        let d = self.device(id)?;
        if !d.ex
            && !matches!(method, "Reset" | "TestCooperativeLevel")
            && (d.not_reset
                || super::super::user32::dxgi_client_extent(state, d.params.hwnd).is_none())
        {
            return Err(D3DERR_DEVICELOST);
        }
        if let Some(result) = self.state_method(id, method, args, memory) {
            return result;
        }
        if let Some(result) = self.resource_device_method(id, method, args, memory) {
            return result;
        }
        if let Some(result) = self.draw_method(id, method, args, memory) {
            return result;
        }
        match method {
            "TestCooperativeLevel" | "CheckDeviceState" => {
                let hwnd = if method == "CheckDeviceState" && args.rdx != 0 {
                    args.rdx
                } else {
                    self.device(id)?.params.hwnd
                };
                if super::super::user32::dxgi_client_extent(state, hwnd).is_none() {
                    return Err(D3DERR_DEVICELOST);
                }
                if self.device(id)?.not_reset {
                    return Err(D3DERR_DEVICENOTRESET);
                }
                Ok(S_OK)
            }
            "GetAvailableTextureMem" => Ok((MAX_TOTAL_BYTES - self.resource_bytes) as u64),
            "GetDirect3D" => {
                let adapter = self.device(id)?.adapter;
                self.return_ref(memory, args.rdx, Some(adapter))
            }
            "GetDeviceCaps" => adapter::caps(memory, args.rdx),
            "GetCreationParameters" => {
                let d = self.device(id)?;
                let mut data = [0; 24];
                data[4..8].copy_from_slice(&1u32.to_le_bytes());
                data[8..16].copy_from_slice(&d.focus.to_le_bytes());
                data[16..20].copy_from_slice(&d.behavior.to_le_bytes());
                put(memory, args.rdx, &data)?;
                Ok(S_OK)
            }
            "GetDisplayMode" | "GetDisplayModeEx" => {
                if args.rdx != 0 {
                    return Err(D3DERR_INVALIDCALL);
                }
                let p = self.device(id)?.params;
                let fields = [p.width, p.height, 60, p.format];
                let mut data = Vec::new();
                if method == "GetDisplayModeEx" {
                    if read32(memory, args.r8)? != 24 {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    data.extend_from_slice(&24u32.to_le_bytes());
                }
                data.extend(fields.into_iter().flat_map(u32::to_le_bytes));
                if method == "GetDisplayModeEx" {
                    data.extend_from_slice(&1u32.to_le_bytes());
                    if args.r9 != 0 {
                        dword(memory, args.r9, 1)?;
                    }
                }
                put(memory, args.r8, &data)?;
                Ok(S_OK)
            }
            "GetNumberOfSwapChains" => Ok(1),
            "Reset" | "ResetEx" => {
                if method == "ResetEx" && args.r8 != 0 {
                    return Err(D3DERR_INVALIDCALL);
                }
                let result = self.reset(state, id, args.rdx, method == "ResetEx", memory);
                if result.is_err() && !self.device(id)?.ex {
                    self.device_mut(id)?.not_reset = true;
                }
                result
            }
            "Present" | "PresentEx" => self.present(state, id, args, memory, method == "PresentEx"),
            "GetBackBuffer" => {
                if args.rdx != 0 || args.r8 != 0 || args.r9 != 0 {
                    return Err(D3DERR_INVALIDCALL);
                }
                let back = self.device(id)?.backbuffer;
                self.return_ref(memory, arg(args, memory, 4)?, Some(back))
            }
            "GetRenderTarget" => {
                let slot = args.rdx as u32 as usize;
                let value = *self
                    .device(id)?
                    .targets
                    .get(slot)
                    .ok_or(D3DERR_INVALIDCALL)?;
                if value.is_none() {
                    ptr(memory, args.r8, 0)?;
                    return Err(D3DERR_NOTFOUND);
                }
                self.return_ref(memory, args.r8, value)
            }
            "GetDepthStencilSurface" => {
                let value = self.device(id)?.depth;
                if value.is_none() {
                    ptr(memory, args.rdx, 0)?;
                    return Err(D3DERR_NOTFOUND);
                }
                self.return_ref(memory, args.rdx, value)
            }
            "SetRenderTarget" => {
                let slot = args.rdx as u32 as usize;
                let surface = args.r8;
                if slot >= 4 || slot == 0 && surface == 0 || self.device(id)?.recording.is_some() {
                    return Err(D3DERR_INVALIDCALL);
                }
                let desc = if surface != 0 {
                    let image = self.image(surface, id)?;
                    let image = image.lock().expect("surface");
                    if image.desc.usage & RENDERTARGET == 0 || image.locked() {
                        return Err(D3DERR_INVALIDCALL);
                    }
                    Some(image.desc)
                } else {
                    None
                };
                let d = self.device_mut(id)?;
                d.targets[slot] = (surface != 0).then_some(surface);
                if slot == 0
                    && let Some(desc) = desc
                {
                    d.pipeline.viewport = Viewport {
                        x: 0,
                        y: 0,
                        width: desc.width,
                        height: desc.height,
                        min_depth: 0.,
                        max_depth: 1.,
                    };
                }
                Ok(S_OK)
            }
            "SetDepthStencilSurface" => {
                if self.device(id)?.recording.is_some() {
                    return Err(D3DERR_INVALIDCALL);
                }
                if args.rdx != 0 {
                    let image = self.image(args.rdx, id)?;
                    let image = image.lock().expect("surface");
                    if image.desc.usage & DEPTHSTENCIL == 0 || image.locked() {
                        return Err(D3DERR_INVALIDCALL);
                    }
                }
                self.device_mut(id)?.depth = (args.rdx != 0).then_some(args.rdx);
                Ok(S_OK)
            }
            "BeginScene" => {
                let d = self.device_mut(id)?;
                if d.in_scene || d.recording.is_some() {
                    return Err(D3DERR_INVALIDCALL);
                }
                d.in_scene = true;
                Ok(S_OK)
            }
            "EndScene" => {
                let d = self.device_mut(id)?;
                if !d.in_scene {
                    return Err(D3DERR_INVALIDCALL);
                }
                d.in_scene = false;
                Ok(S_OK)
            }
            "Clear" => self.clear(id, args, memory),
            "CreateQuery" => {
                let kind = args.rdx as u32;
                if !matches!(kind, 8 | 9 | 10 | 12) {
                    return Err(D3DERR_NOTAVAILABLE);
                }
                if args.r8 == 0 {
                    return Ok(S_OK);
                }
                ptr(memory, args.r8, 0)?;
                let handle = self.create(
                    memory,
                    Interface::Query,
                    Kind::Query(Query {
                        kind,
                        state: QueryState::Idle,
                    }),
                    Some(id),
                    1,
                )?;
                ptr(memory, args.r8, handle)?;
                Ok(S_OK)
            }
            _ => Err(E_NOTIMPL),
        }
    }

    pub(super) fn query_method(
        &mut self,
        state: &ServicesState,
        id: u64,
        method: &str,
        a: &Win64Args,
        m: &mut GuestMemory,
    ) -> Hr<u64> {
        let object = self.object(id)?;
        let owner = object.owner.ok_or(D3DERR_INVALIDCALL)?;
        if method == "GetDevice" {
            return self.return_ref(m, a.rdx, Some(owner));
        }
        let Kind::Query(query) = &object.kind else {
            return Err(D3DERR_INVALIDCALL);
        };
        let kind = query.kind;
        let size = if matches!(kind, 10 | 12) { 8 } else { 4 };
        match method {
            "GetType" => Ok(u64::from(kind)),
            "GetDataSize" => Ok(size),
            "Issue" => {
                let flags = a.rdx as u32;
                let samples = self.device(owner)?.samples;
                let next = match (kind, flags, query.state) {
                    (9, 2, _) => QueryState::Begun(samples),
                    (9, 1, QueryState::Begun(begin)) => {
                        QueryState::Ready(samples.checked_sub(begin).ok_or(D3DERR_INVALIDCALL)?)
                    }
                    (8, 1, _) => QueryState::Ready(1),
                    (10, 1, _) => QueryState::Ready(state.clock.performance_count()),
                    (12, 1, _) => QueryState::Ready(10_000_000),
                    _ => return Err(D3DERR_INVALIDCALL),
                };
                let Kind::Query(query) = &mut self.object_mut(id)?.kind else {
                    return Err(D3DERR_INVALIDCALL);
                };
                query.state = next;
                Ok(S_OK)
            }
            "GetData" => {
                if a.r9 & !1 != 0 || a.rdx == 0 && a.r8 != 0 || a.rdx != 0 && a.r8 < size {
                    return Err(D3DERR_INVALIDCALL);
                }
                let QueryState::Ready(value) = query.state else {
                    return Ok(S_FALSE);
                };
                if a.rdx != 0 {
                    put(m, a.rdx, &value.to_le_bytes()[..size as usize])?;
                }
                Ok(S_OK)
            }
            _ => Err(E_NOTIMPL),
        }
    }
}
