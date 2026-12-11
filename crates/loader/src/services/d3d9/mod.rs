// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic desktop Direct3D 9 COM state and typed service entry points.
mod abi;
mod adapter;
mod device;
mod draw;
#[path = "../dxva2.rs"]
pub(crate) mod dxva2;
mod resource_calls;
mod resources;
mod state;

use super::ServicesState;
use crate::cpu::{CpuState, ExitReason};
use crate::graphics::GraphicsBackendId;
use crate::imports::{ImportRegistry, ServiceStatus, Win64Args};
use crate::memory::GuestMemory;
use crate::runtime::ServiceContext;
use abi::Interface;
use resources::{Buffer, ImageRef, TextureResource};
use state::{Block, Pipeline, Recording};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use xenora_d3d9::bytecode::{Shader, Usage};
use xenora_d3d9::raster::{Framebuffer, Scene, VertexFormat};

pub(super) const S_OK: u64 = 0;
pub(super) const S_FALSE: u64 = 1;
pub(super) const E_NOINTERFACE: u64 = 0x8000_4002;
pub(super) const E_POINTER: u64 = 0x8000_4003;
pub(super) const E_NOTIMPL: u64 = 0x8000_4001;
pub(super) const D3DERR_INVALIDCALL: u64 = 0x8876_086c;
pub(super) const D3DERR_NOTAVAILABLE: u64 = 0x8876_086a;
pub(super) const D3DERR_NOTFOUND: u64 = 0x8876_0866;
pub(super) const D3DERR_DEVICELOST: u64 = 0x8876_0868;
const D3DERR_DEVICENOTRESET: u64 = 0x8876_0869;
pub(super) const D3DERR_OUTOFVIDEOMEMORY: u64 = 0x8876_017c;
const MAX_OBJECTS: usize = 4096;
pub(super) type Hr<T> = Result<T, u64>;

type Backend = Arc<dyn Fn(&Scene) -> Result<Framebuffer, String> + Send + Sync>;
type Presenter =
    Arc<dyn for<'a> Fn(PresentRequest<'a>) -> Result<Option<Vec<u8>>, String> + Send + Sync>;

/// Native render requests use the same concrete draw snapshot as the
/// independent CPU reference. A failed native draw never publishes pixels.
pub fn set_backend<F>(state: &ServicesState, backend: F)
where
    F: Fn(&Scene) -> Result<Framebuffer, String> + Send + Sync + 'static,
{
    state.d3d9.lock().expect("D3D9 state").backend = Some(Arc::new(backend));
}

pub enum PresentRequest<'a> {
    Present {
        device: u64,
        width: u32,
        height: u32,
        pixels: &'a [u8],
    },
    Release(u64),
}
pub fn set_presenter<F>(state: &ServicesState, presenter: F)
where
    F: for<'a> Fn(PresentRequest<'a>) -> Result<Option<Vec<u8>>, String> + Send + Sync + 'static,
{
    state.d3d9.lock().expect("D3D9 state").presenter = Some(Arc::new(presenter));
}

/// Diagnostics count actually completed native/reference draws and presentations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Diagnostics {
    pub reference_draws: u64,
    pub native_draws: u64,
    pub presents: u64,
}
pub fn diagnostics(state: &ServicesState) -> Diagnostics {
    state.d3d9.lock().expect("D3D9 state").diagnostics
}

pub(super) fn bytes(memory: &GuestMemory, address: u64, count: usize) -> Hr<Vec<u8>> {
    if count > resources::MAX_TOTAL_BYTES || count != 0 && address == 0 {
        return Err(D3DERR_INVALIDCALL);
    }
    let mut data = vec![0; count];
    memory
        .read_bytes(address, &mut data)
        .map_err(|_| D3DERR_INVALIDCALL)?;
    Ok(data)
}
pub(super) fn put(memory: &mut GuestMemory, address: u64, data: &[u8]) -> Hr<()> {
    if address == 0 {
        return Err(E_POINTER);
    }
    memory
        .write_bytes(address, data)
        .map_err(|_| D3DERR_INVALIDCALL)
}
pub(super) fn ptr(memory: &mut GuestMemory, address: u64, value: u64) -> Hr<()> {
    put(memory, address, &value.to_le_bytes())
}
pub(super) fn dword(memory: &mut GuestMemory, address: u64, value: u32) -> Hr<()> {
    put(memory, address, &value.to_le_bytes())
}
pub(super) fn read32(memory: &GuestMemory, address: u64) -> Hr<u32> {
    memory.read_u32(address).map_err(|_| D3DERR_INVALIDCALL)
}
pub(super) fn arg(args: &Win64Args, memory: &GuestMemory, index: usize) -> Hr<u64> {
    args.get(index, memory).map_err(|_| D3DERR_INVALIDCALL)
}
pub(super) fn rect(memory: &GuestMemory, address: u64) -> Hr<Option<xenora_d3d9::raster::Rect>> {
    if address == 0 {
        return Ok(None);
    }
    let data = bytes(memory, address, 16)?;
    let v: Vec<_> = data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| i32::from_le_bytes(*c))
        .collect();
    if v.iter().any(|&x| x < 0) || v[0] >= v[2] || v[1] >= v[3] {
        return Err(D3DERR_INVALIDCALL);
    }
    Ok(Some(xenora_d3d9::raster::Rect {
        left: v[0] as u32,
        top: v[1] as u32,
        right: v[2] as u32,
        bottom: v[3] as u32,
    }))
}

#[derive(Clone, Debug)]
pub(super) struct VertexDecl {
    pub stream: usize,
    pub offset: usize,
    pub format: VertexFormat,
    pub usage: Usage,
    pub usage_index: u8,
    pub raw: [u8; 8],
}

pub(super) struct ShaderObject {
    shader: Shader,
    tokens: Vec<u32>,
}

pub(super) struct Surface {
    image: ImageRef,
    container: Option<u64>,
    implicit: bool,
    owns_bytes: bool,
}

struct CreateDeviceRequest {
    adapter: u64,
    ex: bool,
    focus: u64,
    behavior: u32,
    params: u64,
    out: u64,
}
#[derive(Clone, Copy)]
struct PresentParams {
    width: u32,
    height: u32,
    format: u32,
    hwnd: u64,
    auto_depth: Option<u32>,
    lockable_backbuffer: bool,
}
pub(super) struct Device {
    adapter: u64,
    ex: bool,
    focus: u64,
    behavior: u32,
    params: PresentParams,
    backbuffer: u64,
    implicit_depth: Option<u64>,
    targets: [Option<u64>; 4],
    depth: Option<u64>,
    pipeline: Pipeline,
    recording: Option<Recording>,
    in_scene: bool,
    not_reset: bool,
    samples: u64,
    draws: usize,
    generation: u64,
    present_count: u64,
}

#[derive(Clone, Copy)]
enum QueryState {
    Idle,
    Begun(u64),
    Ready(u64),
}
struct Query {
    kind: u32,
    state: QueryState,
}

enum Kind {
    Adapter,
    Device(Box<Device>),
    Buffer(Buffer),
    Texture(TextureResource),
    Surface(Surface),
    Declaration(Vec<VertexDecl>),
    Shader(ShaderObject),
    StateBlock(Box<Block>),
    Query(Query),
    Manager(dxva2::Manager),
}
struct Object {
    interface: Interface,
    kind: Kind,
    owner: Option<u64>,
    public_refs: u32,
    bytes: usize,
    priority: u32,
    private_data: BTreeMap<[u8; 16], Vec<u8>>,
}

#[derive(Default)]
pub(crate) struct D3d9 {
    heap: Option<u64>,
    objects: BTreeMap<u64, Object>,
    vtables: BTreeMap<Interface, Vec<u64>>,
    allocated: usize,
    resource_bytes: usize,
    backend: Option<Backend>,
    presenter: Option<Presenter>,
    diagnostics: Diagnostics,
    perf_depth: u32,
    perf_options: u32,
    perf_markers: u64,
}

impl Object {
    fn edges(&self) -> Vec<u64> {
        let mut result: Vec<_> = self.owner.into_iter().collect();
        match &self.kind {
            Kind::Device(d) => {
                result.push(d.adapter);
                if d.backbuffer != 0 {
                    result.push(d.backbuffer);
                }
                result.extend(d.implicit_depth);
                result.extend(d.targets.iter().flatten().copied());
                result.extend(d.depth);
                result.extend(d.pipeline.references());
                if let Some(recording) = &d.recording {
                    result.extend(recording.pipeline.references());
                }
            }
            Kind::Surface(s) => result.extend(s.container),
            Kind::StateBlock(b) => result.extend(b.pipeline.references()),
            Kind::Manager(m) => result.extend(m.references()),
            _ => {}
        }
        result
    }
}

impl D3d9 {
    fn heap(&mut self, memory: &mut GuestMemory) -> Hr<u64> {
        match self.heap {
            Some(heap) if memory.has_heap(heap) => Ok(heap),
            Some(_) => Err(D3DERR_OUTOFVIDEOMEMORY),
            None => {
                let heap = memory
                    .create_private_heap(0)
                    .ok_or(D3DERR_OUTOFVIDEOMEMORY)?;
                self.heap = Some(heap);
                Ok(heap)
            }
        }
    }
    fn create(
        &mut self,
        memory: &mut GuestMemory,
        interface: Interface,
        kind: Kind,
        owner: Option<u64>,
        public_refs: u32,
    ) -> Hr<u64> {
        if self.allocated >= MAX_OBJECTS || owner.is_some_and(|id| !self.objects.contains_key(&id))
        {
            return Err(D3DERR_OUTOFVIDEOMEMORY);
        }
        let size = match &kind {
            Kind::Buffer(b) => b.bytes.len(),
            Kind::Texture(t) => t.bytes_len(),
            Kind::Surface(s) if s.owns_bytes => s.image.lock().expect("D3D9 surface").bytes.len(),
            Kind::Shader(s) => {
                use xenora_d3d9::bytecode::{Declaration, Instruction, Source};
                s.tokens.len() * 4
                    + s.shader.declarations.len() * std::mem::size_of::<Declaration>()
                    + s.shader
                        .instructions
                        .iter()
                        .map(|instruction| {
                            std::mem::size_of::<Instruction>()
                                + instruction.src.len() * std::mem::size_of::<Source>()
                                + instruction.literal.len() * 4
                        })
                        .sum::<usize>()
                    + s.shader.constant_metadata_bytes()
            }
            Kind::Declaration(d) => d.len() * std::mem::size_of::<VertexDecl>(),
            _ => 0,
        };
        if self
            .resource_bytes
            .checked_add(size)
            .is_none_or(|n| n > resources::MAX_TOTAL_BYTES)
        {
            return Err(D3DERR_OUTOFVIDEOMEMORY);
        }
        let heap = self.heap(memory)?;
        let table = self.vtables.get(&interface).ok_or(E_NOTIMPL)?;
        let addr = memory
            .map_heap_allocation(heap, 8 + 8 * table.len())
            .map_err(|_| D3DERR_OUTOFVIDEOMEMORY)?;
        let mut data = Vec::with_capacity(8 + 8 * table.len());
        data.extend_from_slice(&(addr + 8).to_le_bytes());
        for slot in table {
            data.extend_from_slice(&slot.to_le_bytes());
        }
        if put(memory, addr, &data).is_err() {
            memory.release_heap_allocation(heap, addr);
            return Err(D3DERR_OUTOFVIDEOMEMORY);
        }
        self.allocated += 1;
        self.resource_bytes += size;
        self.objects.insert(
            addr,
            Object {
                interface,
                kind,
                owner,
                public_refs,
                bytes: size,
                priority: 0,
                private_data: BTreeMap::new(),
            },
        );
        Ok(addr)
    }
    fn object(&self, id: u64) -> Hr<&Object> {
        self.objects.get(&id).ok_or(D3DERR_INVALIDCALL)
    }
    fn object_mut(&mut self, id: u64) -> Hr<&mut Object> {
        self.objects.get_mut(&id).ok_or(D3DERR_INVALIDCALL)
    }
    fn device(&self, id: u64) -> Hr<&Device> {
        match &self.object(id)?.kind {
            Kind::Device(d) => Ok(d),
            _ => Err(D3DERR_INVALIDCALL),
        }
    }
    fn device_mut(&mut self, id: u64) -> Hr<&mut Device> {
        match &mut self.object_mut(id)?.kind {
            Kind::Device(d) => Ok(d),
            _ => Err(D3DERR_INVALIDCALL),
        }
    }
    fn image(&self, id: u64, owner: u64) -> Hr<ImageRef> {
        let object = self.object(id)?;
        if object.owner != Some(owner) {
            return Err(D3DERR_INVALIDCALL);
        }
        match &object.kind {
            Kind::Surface(s) => Ok(Arc::clone(&s.image)),
            _ => Err(D3DERR_INVALIDCALL),
        }
    }
    fn verify_owner(&self, id: u64, owner: u64, interfaces: &[Interface]) -> Hr<()> {
        if id == 0 {
            return Ok(());
        }
        let object = self.object(id)?;
        if object.owner != Some(owner) || !interfaces.contains(&object.interface) {
            return Err(D3DERR_INVALIDCALL);
        }
        Ok(())
    }
    fn add_ref(&mut self, id: u64) -> Hr<u32> {
        let object = self.object_mut(id)?;
        object.public_refs = object
            .public_refs
            .checked_add(1)
            .ok_or(D3DERR_OUTOFVIDEOMEMORY)?;
        Ok(object.public_refs)
    }
    fn release(&mut self, id: u64) -> Hr<u32> {
        let object = self.object_mut(id)?;
        object.public_refs = object
            .public_refs
            .checked_sub(1)
            .ok_or(D3DERR_INVALIDCALL)?;
        Ok(object.public_refs)
    }
    fn return_ref(&mut self, memory: &mut GuestMemory, out: u64, id: Option<u64>) -> Hr<u64> {
        if out == 0 || !memory.can_write(out, 8) {
            return Err(E_POINTER);
        }
        if let Some(id) = id {
            self.add_ref(id)?;
        }
        ptr(memory, out, id.unwrap_or(0))?;
        Ok(S_OK)
    }

    // Mark external COM roots and their retained children. Bound identities
    // remain live after an application releases its pointer. Cycles between a
    // device and its bound resources do not leak when the last root disappears.
    // Identity allocations stay reserved for the session so stale pointers
    // cannot name a later object at a reused address.
    fn collect(&mut self, memory: &mut GuestMemory) {
        let mut live = BTreeSet::new();
        let mut pending: Vec<_> = self
            .objects
            .iter()
            .filter_map(|(&id, o)| (o.public_refs != 0).then_some(id))
            .collect();
        while let Some(id) = pending.pop() {
            if live.insert(id)
                && let Some(object) = self.objects.get(&id)
            {
                pending.extend(object.edges());
            }
        }
        let dead: Vec<_> = self
            .objects
            .keys()
            .filter(|id| !live.contains(id))
            .copied()
            .collect();
        for id in dead {
            if let Some(object) = self.objects.remove(&id) {
                self.resource_bytes -= object.bytes;
                match &object.kind {
                    Kind::Buffer(b) => b.release_map(memory),
                    Kind::Surface(s) if Arc::strong_count(&s.image) == 1 => {
                        s.image.lock().expect("surface").release_map(memory)
                    }
                    Kind::Texture(t) => {
                        for image in t.faces.iter().flatten() {
                            if Arc::strong_count(image) == 1 {
                                image.lock().expect("surface").release_map(memory);
                            }
                        }
                    }
                    Kind::Device(_) => {
                        if let Some(presenter) = &self.presenter
                            && let Err(error) = presenter(PresentRequest::Release(id))
                        {
                            eprintln!("D3D9 presentation release: {error}");
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn invoke(
        &mut self,
        state: &ServicesState,
        interface: Interface,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
        cpu: &CpuState,
    ) -> Hr<u64> {
        let id = args.rcx;
        let actual = self.object(id)?.interface;
        if interface != actual {
            return Err(D3DERR_INVALIDCALL);
        }
        match method {
            "QueryInterface" => {
                if args.r8 == 0 || !memory.can_write(args.r8, 8) {
                    return Err(E_POINTER);
                }
                ptr(memory, args.r8, 0)?;
                let iid: [u8; 16] = bytes(memory, args.rdx, 16)?.try_into().unwrap();
                if !interface.supports(&iid) {
                    return Err(E_NOINTERFACE);
                }
                self.return_ref(memory, args.r8, Some(id))
            }
            "AddRef" => self.add_ref(id).map(u64::from),
            "Release" => self.release(id).map(u64::from),
            _ => match interface {
                Interface::Adapter | Interface::AdapterEx => {
                    self.adapter_method(state, id, method, args, memory)
                }
                Interface::Device | Interface::DeviceEx => {
                    self.device_method(state, id, method, args, memory, cpu)
                }
                Interface::Manager => dxva2::invoke(self, id, method, args, memory),
                _ => self.child_method(state, id, interface, method, args, memory),
            },
        }
    }
}

fn register_method(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    interface: Interface,
    method: &'static str,
) -> u64 {
    const INTERNAL: &str = "xenora_d3d9_internal.dll";
    let name = format!("{interface:?}_{method}");
    let shared = Arc::clone(state);
    registry.register_with_status(
        INTERNAL,
        &name,
        ServiceStatus::Partial,
        move |args: &Win64Args, cpu: &mut CpuState, memory: &mut GuestMemory| {
            let mut d = shared.d3d9.lock().expect("D3D9 state");
            let result = d.invoke(&shared, interface, method, args, memory, cpu);
            d.collect(memory);
            match result {
                Ok(value) => Ok(value),
                Err(error) if abi::non_hresult(interface, method) => {
                    Err(ExitReason::ProcessExit(error as u32))
                }
                Err(error) => Ok(error),
            }
        },
    );
    let index = registry
        .service_index(INTERNAL, &name)
        .expect("D3D9 method");
    registry.dynamic_trampolines().expose(index)
}
pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let tables = Interface::ALL
        .iter()
        .copied()
        .map(|interface| {
            let methods = interface
                .methods()
                .iter()
                .map(|method| register_method(registry, state, interface, method))
                .collect();
            (interface, methods)
        })
        .collect();
    state.d3d9.lock().expect("D3D9 state").vtables = tables;
}

pub(crate) fn direct3d_create9(
    context: &mut ServiceContext<'_>,
    sdk: u32,
) -> Result<u64, ExitReason> {
    if sdk != 32 {
        return Ok(0);
    }
    let mut d = context.state.d3d9.lock().expect("D3D9 state");
    Ok(
        d.create(context.memory, Interface::Adapter, Kind::Adapter, None, 1)
            .unwrap_or(0),
    )
}
pub(crate) fn direct3d_create9_ex(
    context: &mut ServiceContext<'_>,
    sdk: u32,
    out: u64,
) -> Result<i32, ExitReason> {
    let result = (|| {
        ptr(context.memory, out, 0)?;
        if sdk != 32 {
            return Err(D3DERR_INVALIDCALL);
        }
        let mut d = context.state.d3d9.lock().expect("D3D9 state");
        let id = d.create(context.memory, Interface::AdapterEx, Kind::Adapter, None, 1)?;
        ptr(context.memory, out, id)?;
        Ok(S_OK)
    })();
    Ok(result.unwrap_or_else(|e| e) as i32)
}

fn valid_marker(memory: &GuestMemory, name: u64) -> bool {
    if name == 0 {
        return false;
    }
    for index in 0..256 {
        match name
            .checked_add(index * 2)
            .and_then(|address| memory.read_u16(address).ok())
        {
            Some(0) => return true,
            None => return false,
            Some(_) => {}
        }
    }
    false
}

pub(crate) fn d3dperf_begin_event(
    context: &mut ServiceContext<'_>,
    _color: u32,
    name: u64,
) -> Result<i32, ExitReason> {
    if !valid_marker(context.memory, name) {
        return Ok(-1);
    }
    let mut d = context.state.d3d9.lock().expect("D3D9 state");
    if d.perf_options & 1 != 0 || d.perf_depth >= 64 {
        return Ok(-1);
    }
    let previous = d.perf_depth;
    d.perf_depth += 1;
    Ok(previous as i32)
}
pub(crate) fn d3dperf_end_event(context: &mut ServiceContext<'_>) -> Result<i32, ExitReason> {
    let mut d = context.state.d3d9.lock().expect("D3D9 state");
    let Some(depth) = d.perf_depth.checked_sub(1) else {
        return Ok(-1);
    };
    d.perf_depth = depth;
    Ok(depth as i32)
}
pub(crate) fn d3dperf_set_marker(
    context: &mut ServiceContext<'_>,
    _color: u32,
    name: u64,
) -> Result<(), ExitReason> {
    if !valid_marker(context.memory, name) {
        return Err(ExitReason::ProcessExit(D3DERR_INVALIDCALL as u32));
    }
    let mut d = context.state.d3d9.lock().expect("D3D9 state");
    d.perf_markers = d.perf_markers.saturating_add(1);
    Ok(())
}
pub(crate) fn d3dperf_get_status(_context: &mut ServiceContext<'_>) -> Result<u32, ExitReason> {
    Ok(0)
}
pub(crate) fn d3dperf_set_options(
    context: &mut ServiceContext<'_>,
    options: u32,
) -> Result<(), ExitReason> {
    if options & !1 != 0 {
        return Err(ExitReason::ProcessExit(D3DERR_INVALIDCALL as u32));
    }
    context.state.d3d9.lock().expect("D3D9 state").perf_options = options;
    Ok(())
}
