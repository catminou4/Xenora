// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded synthetic Windows DXGI object model. Interface inheritance and
//! descriptor layouts follow the public Microsoft Win32 DXGI documentation.
//! Adapter and output properties describe the synthetic guest display.

mod swapchain;

use super::{ServicesState, user32};
use crate::cpu::{CpuState, ExitReason};
use crate::imports::{ImportRegistry, ServiceStatus, Win64Args};
use crate::memory::GuestMemory;
use std::collections::BTreeMap;
use std::sync::Arc;

const INTERNAL: &str = "xenora_dxgi_internal.dll";
const MAX_OBJECTS: usize = 1024;
const SYNTHETIC_REFRESH_MS: u32 = 17;

const S_OK: u64 = 0;
const E_NOTIMPL: u64 = 0x8000_4001;
const E_NOINTERFACE: u64 = 0x8000_4002;
const E_INVALIDARG: u64 = 0x8007_0057;
const E_POINTER: u64 = 0x8000_4003;
const E_OUTOFMEMORY: u64 = 0x8007_000e;
const DXGI_ERROR_INVALID_CALL: u64 = 0x887a_0001;
const DXGI_ERROR_NOT_FOUND: u64 = 0x887a_0002;
const DXGI_ERROR_MORE_DATA: u64 = 0x887a_0003;
const DXGI_ERROR_UNSUPPORTED: u64 = 0x887a_0004;

const ADAPTER_LUID: u64 = 0x5845_4e4f_0000_0001;

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6],
        d[7],
    ]
}

const IID_UNKNOWN: [u8; 16] = guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_OBJECT: [u8; 16] = guid(
    0xaec22fb8,
    0x76f3,
    0x4639,
    [0x9b, 0xe0, 0x28, 0xeb, 0x43, 0xa6, 0x7a, 0x2e],
);
const IID_FACTORY: [u8; 16] = guid(
    0x7b7166ec,
    0x21c7,
    0x44ae,
    [0xb2, 0x1a, 0xc9, 0xae, 0x32, 0x1a, 0xe3, 0x69],
);
const IID_FACTORY1: [u8; 16] = guid(
    0x770aae78,
    0xf26f,
    0x4dba,
    [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
);
const IID_FACTORY2: [u8; 16] = guid(
    0x50c83a1c,
    0xe072,
    0x4c48,
    [0x87, 0xb0, 0x36, 0x30, 0xfa, 0x36, 0xa6, 0xd0],
);
const IID_FACTORY3: [u8; 16] = guid(
    0x25483823,
    0xcd46,
    0x4c7d,
    [0x86, 0xca, 0x47, 0xaa, 0x95, 0xb8, 0x37, 0xbd],
);
const IID_FACTORY4: [u8; 16] = guid(
    0x1bc6ea02,
    0xef36,
    0x464f,
    [0xbf, 0x0c, 0x21, 0xca, 0x39, 0xe5, 0x16, 0x8a],
);
const IID_FACTORY5: [u8; 16] = guid(
    0x7632e1f5,
    0xee65,
    0x4dca,
    [0x87, 0xfd, 0x84, 0xcd, 0x75, 0xf8, 0x83, 0x8d],
);
const IID_ADAPTER: [u8; 16] = guid(
    0x2411e7e1,
    0x12ac,
    0x4ccf,
    [0xbd, 0x14, 0x97, 0x98, 0xe8, 0x53, 0x4d, 0xc0],
);
const IID_ADAPTER1: [u8; 16] = guid(
    0x29038f61,
    0x3839,
    0x4626,
    [0x91, 0xfd, 0x08, 0x68, 0x79, 0x01, 0x1a, 0x05],
);
const IID_ADAPTER2: [u8; 16] = guid(
    0x0aa1ae0a,
    0xfa0e,
    0x4b84,
    [0x86, 0x44, 0xe0, 0x5f, 0xf8, 0xe5, 0xac, 0xb5],
);
const IID_OUTPUT: [u8; 16] = guid(
    0xae02eedb,
    0xc735,
    0x4690,
    [0x8d, 0x52, 0x5a, 0x8d, 0xc2, 0x02, 0x13, 0xaa],
);

enum ObjectKind {
    Factory { flags: u32, hwnd: u64 },
    Adapter,
    Output,
    SwapChain(swapchain::SwapChain),
    Surface(swapchain::Surface),
}

struct Object {
    kind: ObjectKind,
    parent: Option<u64>,
    refs: u32,
}

#[derive(Default)]
struct Vtables {
    factory: Vec<u64>,
    adapter: Vec<u64>,
    output: Vec<u64>,
    swapchain: Vec<u64>,
    surface: Vec<u64>,
}

#[derive(Default)]
pub(crate) struct DxgiState {
    heap: Option<u64>,
    // Retain each guest allocation until teardown. None marks an address
    // whose last reference was released; no new object may take its place.
    objects: BTreeMap<u64, Option<Object>>,
    vtables: Vtables,
    released_d3d11_devices: Vec<u64>,
}

impl DxgiState {
    fn live(&self, address: u64) -> Option<&Object> {
        self.objects.get(&address)?.as_ref()
    }

    fn live_mut(&mut self, address: u64) -> Option<&mut Object> {
        self.objects.get_mut(&address)?.as_mut()
    }

    fn has_swapchain_for_hwnd(&self, hwnd: u64) -> bool {
        self.objects.values().flatten().any(
            |object| matches!(&object.kind, ObjectKind::SwapChain(chain) if chain.hwnd == hwnd),
        )
    }

    fn add_ref(&mut self, address: u64) -> Option<u32> {
        let object = self.live_mut(address)?;
        object.refs = object.refs.checked_add(1)?;
        Some(object.refs)
    }

    fn release(
        &mut self,
        state: &ServicesState,
        mut memory: Option<&mut GuestMemory>,
        address: u64,
    ) -> Option<u32> {
        let object = self.live_mut(address)?;
        object.refs -= 1;
        if object.refs != 0 {
            return Some(object.refs);
        }
        let object = self.objects.get_mut(&address)?.take()?;
        if let Some(device) = swapchain::release(state, memory.as_deref_mut(), address, object.kind)
        {
            self.released_d3d11_devices.push(device);
        }
        if let Some(parent) = object.parent {
            self.release(state, memory, parent);
        }
        Some(0)
    }

    // The swapchain owns the identity of each current back-buffer even
    // while it has no external COM references. Only GetBuffer can revive
    // its dormant view; stale addresses from a resized chain stay tombstones.
    fn revive_surface(
        &mut self,
        address: u64,
        surface: swapchain::Surface,
        parent: u64,
    ) -> Result<u64, u64> {
        if !matches!(self.objects.get(&address), Some(None)) {
            return Err(DXGI_ERROR_INVALID_CALL);
        }
        self.add_ref(parent).ok_or(E_OUTOFMEMORY)?;
        self.objects.insert(
            address,
            Some(Object {
                kind: ObjectKind::Surface(surface),
                parent: Some(parent),
                refs: 1,
            }),
        );
        Ok(address)
    }

    fn create(
        &mut self,
        memory: &mut GuestMemory,
        kind: ObjectKind,
        parent: Option<u64>,
    ) -> Result<u64, u64> {
        if self.objects.len() >= MAX_OBJECTS {
            return Err(E_OUTOFMEMORY);
        }
        if let Some(parent) = parent {
            let object = self.live(parent).ok_or(DXGI_ERROR_INVALID_CALL)?;
            if object.refs == u32::MAX {
                return Err(E_OUTOFMEMORY);
            }
        }
        let vtable = match &kind {
            ObjectKind::Factory { .. } => &self.vtables.factory,
            ObjectKind::Adapter => &self.vtables.adapter,
            ObjectKind::Output => &self.vtables.output,
            ObjectKind::SwapChain(_) => &self.vtables.swapchain,
            ObjectKind::Surface(_) => &self.vtables.surface,
        };
        if vtable.is_empty() {
            return Err(E_NOTIMPL);
        }
        let heap = match self.heap {
            Some(heap) if memory.has_heap(heap) => heap,
            Some(_) => return Err(E_OUTOFMEMORY),
            None => {
                let heap = memory.create_private_heap(0).ok_or(E_OUTOFMEMORY)?;
                self.heap = Some(heap);
                heap
            }
        };
        let size = 8 + vtable.len() * 8;
        let address = memory
            .map_heap_allocation(heap, size)
            .map_err(|_| E_OUTOFMEMORY)?;
        if self.objects.contains_key(&address) {
            return Err(E_OUTOFMEMORY);
        }
        let mut bytes = Vec::with_capacity(size);
        bytes.extend_from_slice(&(address + 8).to_le_bytes());
        for entry in vtable {
            bytes.extend_from_slice(&entry.to_le_bytes());
        }
        memory
            .write_bytes(address, &bytes)
            .map_err(|_| E_OUTOFMEMORY)?;
        if let Some(parent) = parent {
            self.add_ref(parent).ok_or(E_OUTOFMEMORY)?;
        }
        self.objects.insert(
            address,
            Some(Object {
                kind,
                parent,
                refs: 1,
            }),
        );
        Ok(address)
    }
}

fn read_guid(memory: &GuestMemory, address: u64) -> Option<[u8; 16]> {
    let mut bytes = [0; 16];
    memory.read_bytes(address, &mut bytes).ok()?;
    Some(bytes)
}

fn write_output(memory: &mut GuestMemory, address: u64, value: u64) -> bool {
    address != 0 && memory.write_u64(address, value).is_ok()
}

fn supported(kind: &ObjectKind, iid: &[u8; 16]) -> bool {
    if matches!(*iid, IID_UNKNOWN | IID_OBJECT) {
        return true;
    }
    match kind {
        ObjectKind::Factory { .. } => matches!(
            *iid,
            IID_FACTORY | IID_FACTORY1 | IID_FACTORY2 | IID_FACTORY3 | IID_FACTORY4 | IID_FACTORY5
        ),
        ObjectKind::Adapter => matches!(*iid, IID_ADAPTER | IID_ADAPTER1 | IID_ADAPTER2),
        ObjectKind::Output => *iid == IID_OUTPUT,
        _ => swapchain::supported(kind, iid),
    }
}

fn return_interface(
    d: &mut DxgiState,
    memory: &mut GuestMemory,
    address: u64,
    iid_address: u64,
    output: u64,
) -> u64 {
    if !write_output(memory, output, 0) {
        return E_POINTER;
    }
    let Some(iid) = read_guid(memory, iid_address) else {
        return E_POINTER;
    };
    let Some(object) = d.live(address) else {
        return DXGI_ERROR_INVALID_CALL;
    };
    if !supported(&object.kind, &iid) {
        return E_NOINTERFACE;
    }
    if d.add_ref(address).is_none() {
        return E_OUTOFMEMORY;
    }
    // The null store validated this exact pointer, under the same guest
    // memory boundary; no guest can change its mapping during this call.
    if !write_output(memory, output, address) {
        d.live_mut(address).expect("live reference").refs -= 1;
        return E_POINTER;
    }
    S_OK
}

type Method =
    fn(&mut DxgiState, &ServicesState, &Win64Args, &mut CpuState, &mut GuestMemory) -> u64;

fn query_interface(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    return_interface(d, memory, args.rcx, args.rdx, args.r8)
}

fn add_ref(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    d.add_ref(args.rcx).map(u64::from).unwrap_or(0)
}

fn release(
    d: &mut DxgiState,
    state: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    d.release(state, Some(memory), args.rcx)
        .map(u64::from)
        .unwrap_or(0)
}

fn get_parent(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !write_output(memory, args.r8, 0) {
        return E_POINTER;
    }
    let Some(object) = d.live(args.rcx) else {
        return DXGI_ERROR_INVALID_CALL;
    };
    let Some(parent) = object.parent else {
        return E_NOINTERFACE;
    };
    return_interface(d, memory, parent, args.rdx, args.r8)
}

fn unsupported(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    if d.live(args.rcx).is_some() {
        E_NOTIMPL
    } else {
        DXGI_ERROR_INVALID_CALL
    }
}

fn create_factory(
    d: &mut DxgiState,
    state: &ServicesState,
    memory: &mut GuestMemory,
    flags: u32,
    iid_address: u64,
    output: u64,
) -> u64 {
    if !write_output(memory, output, 0) {
        return E_POINTER;
    }
    if flags != 0 {
        return DXGI_ERROR_UNSUPPORTED;
    }
    let Some(iid) = read_guid(memory, iid_address) else {
        return E_POINTER;
    };
    let kind = ObjectKind::Factory { flags, hwnd: 0 };
    if !supported(&kind, &iid) {
        return E_NOINTERFACE;
    }
    new_interface(d, state, memory, kind, None, output)
}

fn new_interface(
    d: &mut DxgiState,
    state: &ServicesState,
    memory: &mut GuestMemory,
    kind: ObjectKind,
    parent: Option<u64>,
    output: u64,
) -> u64 {
    let address = match d.create(memory, kind, parent) {
        Ok(address) => address,
        Err(error) => return error,
    };
    if !write_output(memory, output, address) {
        d.release(state, Some(&mut *memory), address);
        return E_POINTER;
    }
    S_OK
}

fn enumerate(
    d: &mut DxgiState,
    state: &ServicesState,
    memory: &mut GuestMemory,
    parent: u64,
    index: u32,
    output: u64,
    adapter: bool,
) -> u64 {
    if !write_output(memory, output, 0) {
        return E_POINTER;
    }
    let expected_parent = match d.live(parent) {
        Some(object) if adapter => matches!(object.kind, ObjectKind::Factory { .. }),
        Some(object) => matches!(object.kind, ObjectKind::Adapter),
        None => false,
    };
    if !expected_parent {
        return DXGI_ERROR_INVALID_CALL;
    }
    if index != 0 {
        return DXGI_ERROR_NOT_FOUND;
    }
    let kind = if adapter {
        ObjectKind::Adapter
    } else {
        ObjectKind::Output
    };
    let existing = d.objects.iter().find_map(|(&address, object)| {
        let object = object.as_ref()?;
        (object.parent == Some(parent)
            && std::mem::discriminant(&object.kind) == std::mem::discriminant(&kind))
        .then_some(address)
    });
    if let Some(address) = existing {
        if d.add_ref(address).is_none() {
            return E_OUTOFMEMORY;
        }
        if !write_output(memory, output, address) {
            d.release(state, Some(&mut *memory), address);
            return E_POINTER;
        }
        return S_OK;
    }
    new_interface(d, state, memory, kind, Some(parent), output)
}

fn enum_adapters(
    d: &mut DxgiState,
    state: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    enumerate(d, state, memory, args.rcx, args.rdx as u32, args.r8, true)
}

fn enum_adapter_by_luid(
    d: &mut DxgiState,
    state: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !write_output(memory, args.r9, 0) {
        return E_POINTER;
    }
    if !matches!(
        d.live(args.rcx).map(|o| &o.kind),
        Some(ObjectKind::Factory { .. })
    ) {
        return DXGI_ERROR_INVALID_CALL;
    }
    let Some(iid) = read_guid(memory, args.r8) else {
        return E_POINTER;
    };
    if args.rdx != ADAPTER_LUID {
        return DXGI_ERROR_NOT_FOUND;
    }
    if !supported(&ObjectKind::Adapter, &iid) {
        return E_NOINTERFACE;
    }
    enumerate(d, state, memory, args.rcx, 0, args.r9, true)
}

fn enum_outputs(
    d: &mut DxgiState,
    state: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    enumerate(d, state, memory, args.rcx, args.rdx as u32, args.r8, false)
}

fn make_window_association(
    d: &mut DxgiState,
    state: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    let Some(ObjectKind::Factory { hwnd, .. }) = d.live_mut(args.rcx).map(|o| &mut o.kind) else {
        return DXGI_ERROR_INVALID_CALL;
    };
    if args.r8 as u32 & !7 != 0
        || (args.rdx == 0 && args.r8 as u32 != 0)
        || (args.rdx != 0 && user32::dxgi_client_extent(state, args.rdx).is_none())
    {
        return DXGI_ERROR_INVALID_CALL;
    }
    *hwnd = args.rdx;
    S_OK
}

fn get_window_association(
    d: &mut DxgiState,
    state: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    let Some(ObjectKind::Factory { hwnd, .. }) = d.live(args.rcx).map(|o| &o.kind) else {
        return DXGI_ERROR_INVALID_CALL;
    };
    let hwnd = if user32::dxgi_client_extent(state, *hwnd).is_some() {
        *hwnd
    } else {
        0
    };
    if write_output(memory, args.rdx, hwnd) {
        S_OK
    } else {
        E_POINTER
    }
}

fn is_current(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    u64::from(matches!(
        d.live(args.rcx).map(|o| &o.kind),
        Some(ObjectKind::Factory { .. })
    ))
}

fn creation_flags(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    match d.live(args.rcx).map(|o| &o.kind) {
        Some(ObjectKind::Factory { flags, .. }) => u64::from(*flags),
        _ => 0,
    }
}

fn stereo_disabled(
    _: &mut DxgiState,
    _: &ServicesState,
    _: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> u64 {
    0
}

fn wide_name(bytes: &mut [u8], name: &str) {
    for (slot, unit) in bytes
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(name.encode_utf16())
    {
        slot.copy_from_slice(&unit.to_le_bytes());
    }
}

fn write_descriptor(memory: &mut GuestMemory, output: u64, bytes: &[u8]) -> u64 {
    if output == 0 || memory.write_bytes(output, bytes).is_err() {
        E_POINTER
    } else {
        S_OK
    }
}

fn adapter_desc(d: &DxgiState, args: &Win64Args, memory: &mut GuestMemory, version: u8) -> u64 {
    if !matches!(d.live(args.rcx).map(|o| &o.kind), Some(ObjectKind::Adapter)) {
        return DXGI_ERROR_INVALID_CALL;
    }
    // Win64 layout: WCHAR[128], four UINTs, three SIZE_Ts, LUID,
    // then Flags (v1) and preemption granularities (v2).
    let mut bytes = [0u8; 320];
    wide_name(&mut bytes[..256], "Apple Silicon (Xenora)");
    // No physical PCI identity, dedicated or shared memory budget is claimed.
    bytes[296..304].copy_from_slice(&ADAPTER_LUID.to_le_bytes());
    bytes[304..308].copy_from_slice(&2u32.to_le_bytes()); // synthetic/software adapter
    let length = match version {
        0 => 304,
        1 => 312,
        _ => 320,
    };
    write_descriptor(memory, args.rdx, &bytes[..length])
}

fn get_adapter_desc(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    adapter_desc(d, args, memory, 0)
}

fn get_adapter_desc1(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    adapter_desc(d, args, memory, 1)
}

fn get_adapter_desc2(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    adapter_desc(d, args, memory, 2)
}

fn output_desc(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !matches!(d.live(args.rcx).map(|o| &o.kind), Some(ObjectKind::Output)) {
        return DXGI_ERROR_INVALID_CALL;
    }
    let mut bytes = [0u8; 96];
    wide_name(&mut bytes[..64], r"\\.\DISPLAY1");
    bytes[72..76].copy_from_slice(&1920u32.to_le_bytes());
    bytes[76..80].copy_from_slice(&1080u32.to_le_bytes());
    bytes[80..84].copy_from_slice(&1u32.to_le_bytes()); // AttachedToDesktop
    bytes[84..88].copy_from_slice(&1u32.to_le_bytes()); // IDENTITY rotation
    bytes[88..96].copy_from_slice(&user32::dxgi_primary_monitor().to_le_bytes());
    write_descriptor(memory, args.rdx, &bytes)
}

// Synthetic progressive modes, independent of the physical host display.
const DISPLAY_EXTENTS: [[u32; 2]; 6] = [
    [640, 480],
    [800, 600],
    [1024, 768],
    [1280, 720],
    [1600, 900],
    [1920, 1080],
];

fn display_mode(extent: [u32; 2], format: u32) -> [u8; 28] {
    let mut bytes = [0; 28];
    for (slot, value) in bytes
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip([extent[0], extent[1], 60, 1, format, 1, 1])
    {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn display_modes(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !matches!(d.live(args.rcx).map(|o| &o.kind), Some(ObjectKind::Output)) {
        return DXGI_ERROR_INVALID_CALL;
    }
    if args.r8 as u32 & !3 != 0 {
        return DXGI_ERROR_UNSUPPORTED;
    }
    let format = args.rdx as u32;
    let count = if matches!(format, 28 | 87) {
        DISPLAY_EXTENTS.len() as u32
    } else {
        0
    };
    if args.r9 == 0 {
        return E_POINTER;
    }
    let Ok(desc) = args.get(4, memory) else {
        return E_POINTER;
    };
    if memory.check_write(args.r9, 4).is_err() {
        return E_POINTER;
    }
    if desc != 0 && count != 0 {
        let Ok(capacity) = memory.read_u32(args.r9) else {
            return E_POINTER;
        };
        if capacity < count {
            return if memory.write_u32(args.r9, count).is_ok() {
                DXGI_ERROR_MORE_DATA
            } else {
                E_POINTER
            };
        }
        let bytes: Vec<u8> = DISPLAY_EXTENTS
            .iter()
            .flat_map(|&extent| display_mode(extent, format))
            .collect();
        if memory.write_bytes(desc, &bytes).is_err() {
            return E_POINTER;
        }
    }
    if memory.write_u32(args.r9, count).is_ok() {
        S_OK
    } else {
        E_POINTER
    }
}

fn closest_matching_mode(
    d: &DxgiState,
    args: &Win64Args,
    memory: &mut GuestMemory,
    device_present: bool,
) -> u64 {
    if !matches!(d.live(args.rcx).map(|o| &o.kind), Some(ObjectKind::Output)) {
        return DXGI_ERROR_INVALID_CALL;
    }
    let mut bytes = [0; 28];
    if args.rdx == 0 || args.r8 == 0 || memory.read_bytes(args.rdx, &mut bytes).is_err() {
        return E_POINTER;
    }
    let [
        width,
        height,
        numerator,
        denominator,
        format,
        scanline,
        scaling,
    ] = std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()));
    if (width == 0) != (height == 0)
        || (numerator != 0 && denominator == 0)
        || scanline > 3
        || scaling > 2
    {
        return DXGI_ERROR_INVALID_CALL;
    }
    // The virtual Direct3D device supports both synthetic display formats.
    // For unspecified format, choose RGBA8 only with a live concerned device.
    let format = match format {
        28 | 87 => format,
        0 if device_present => 28,
        0 => return DXGI_ERROR_INVALID_CALL,
        _ => return DXGI_ERROR_UNSUPPORTED,
    };
    let extent = if width == 0 {
        [1920, 1080]
    } else {
        *DISPLAY_EXTENTS
            .iter()
            .min_by_key(|extent| {
                u64::from(extent[0].abs_diff(width)) + u64::from(extent[1].abs_diff(height))
            })
            .expect("synthetic mode list is nonempty")
    };
    write_descriptor(memory, args.r8, &display_mode(extent, format))
}

fn expose_closest_matching_mode(registry: &mut ImportRegistry, state: &Arc<ServicesState>) -> u64 {
    let shared = Arc::clone(state);
    registry.register_with_status(
        INTERNAL,
        "FindClosestMatchingMode",
        ServiceStatus::Partial,
        move |args: &Win64Args, _: &mut CpuState, memory: &mut GuestMemory| {
            let device = if args.r9 == 0 {
                None
            } else {
                match super::d3d11::retain_swapchain_device(&shared, args.r9) {
                    Ok((device, _, _)) => Some(device),
                    Err(_) => return Ok(DXGI_ERROR_INVALID_CALL),
                }
            };
            let result = {
                let d = shared.dxgi.lock().expect("DXGI state");
                closest_matching_mode(&d, args, memory, device.is_some())
            };
            if let Some(device) = device {
                super::d3d11::release_swapchain_device(&shared, device);
            }
            Ok(result)
        },
    );
    let index = registry
        .service_index(INTERNAL, "FindClosestMatchingMode")
        .unwrap();
    registry.dynamic_trampolines().expose(index)
}

fn check_feature_support(
    d: &mut DxgiState,
    _: &ServicesState,
    args: &Win64Args,
    _: &mut CpuState,
    memory: &mut GuestMemory,
) -> u64 {
    if !matches!(
        d.live(args.rcx).map(|o| &o.kind),
        Some(ObjectKind::Factory { .. })
    ) {
        return DXGI_ERROR_INVALID_CALL;
    }
    // DXGI_FEATURE_PRESENT_ALLOW_TEARING is the only feature in this profile.
    // The headless presenter does not implement tearing.
    if args.rdx as u32 != 0 || args.r9 as u32 != 4 {
        return E_INVALIDARG;
    }
    write_descriptor(memory, args.r8, &0u32.to_le_bytes())
}

// Model one synthetic refresh as 17 ms on the cooperative guest clock.
fn expose_wait_for_vblank(registry: &mut ImportRegistry, state: &Arc<ServicesState>) -> u64 {
    let shared = Arc::clone(state);
    registry.register_with_status(
        INTERNAL,
        "WaitForVBlank",
        ServiceStatus::Partial,
        move |args: &Win64Args, cpu: &mut CpuState, _: &mut GuestMemory| {
            // Complete any pending guest sleep before sampling live state.
            super::sysinfo::sleep_typed(&shared, cpu.gs_base, SYNTHETIC_REFRESH_MS)?;
            let valid = matches!(
                shared
                    .dxgi
                    .lock()
                    .expect("DXGI state")
                    .live(args.rcx)
                    .map(|object| &object.kind),
                Some(ObjectKind::Output)
            );
            Ok(if valid { S_OK } else { DXGI_ERROR_INVALID_CALL })
        },
    );
    let index = registry
        .service_index(INTERNAL, "WaitForVBlank")
        .expect("DXGI vblank");
    registry.dynamic_trampolines().expose(index)
}

fn expose(
    registry: &mut ImportRegistry,
    name: &str,
    state: &Arc<ServicesState>,
    method: Method,
) -> u64 {
    let shared = Arc::clone(state);
    registry.register_with_status(
        INTERNAL,
        name,
        ServiceStatus::Partial,
        move |args: &Win64Args, cpu: &mut CpuState, memory: &mut GuestMemory| {
            let (result, released) = {
                let mut d = shared.dxgi.lock().expect("DXGI state");
                let result = method(&mut d, &shared, args, cpu, memory);
                (result, std::mem::take(&mut d.released_d3d11_devices))
            };
            finish_device_releases(&shared, released);
            Ok::<u64, ExitReason>(result)
        },
    );
    let index = registry
        .service_index(INTERNAL, name)
        .expect("registered DXGI method");
    registry.dynamic_trampolines().expose(index)
}

/// The chain owns a D3D11 device reference transferred by its creator upon
/// success. DXGI returns any final device references after dropping its lock.
fn finish_device_releases(state: &ServicesState, released: Vec<u64>) {
    for device in released {
        super::d3d11::release_swapchain_device(state, device);
    }
}

/// A D3D11 device owns one synthetic adapter reference, and the adapter in
/// turn retains its factory. The combined device/swapchain path uses that
/// very factory, so GetParent returns the same live identity.
pub(super) fn create_d3d11_adapter(
    state: &ServicesState,
    memory: &mut GuestMemory,
) -> Result<u64, u64> {
    let mut d = state.dxgi.lock().expect("DXGI state");
    let factory = d.create(memory, ObjectKind::Factory { flags: 0, hwnd: 0 }, None)?;
    let adapter = d.create(memory, ObjectKind::Adapter, Some(factory));
    d.release(state, Some(&mut *memory), factory);
    adapter
}

pub(super) fn retain_d3d11_adapter(state: &ServicesState, adapter: u64) -> Result<u64, u64> {
    let mut d = state.dxgi.lock().expect("DXGI state");
    if !matches!(
        d.live(adapter).map(|object| &object.kind),
        Some(ObjectKind::Adapter)
    ) {
        return Err(DXGI_ERROR_INVALID_CALL);
    }
    d.add_ref(adapter).ok_or(E_OUTOFMEMORY)?;
    Ok(adapter)
}

pub(super) fn return_d3d11_adapter(
    state: &ServicesState,
    memory: &mut GuestMemory,
    adapter: u64,
    iid: Option<u64>,
    output: u64,
) -> Result<u64, u64> {
    let mut d = state.dxgi.lock().expect("DXGI state");
    let status = if let Some(iid) = iid {
        return_interface(&mut d, memory, adapter, iid, output)
    } else {
        if !write_output(memory, output, 0) {
            return Err(E_POINTER);
        }
        d.add_ref(adapter).ok_or(E_OUTOFMEMORY)?;
        if !write_output(memory, output, adapter) {
            d.release(state, Some(&mut *memory), adapter);
            return Err(E_POINTER);
        }
        S_OK
    };
    if status == S_OK {
        Ok(status)
    } else {
        Err(status)
    }
}

pub(super) fn release_d3d11_adapter(state: &ServicesState, adapter: u64) {
    let mut d = state.dxgi.lock().expect("DXGI state");
    if matches!(
        d.live(adapter).map(|object| &object.kind),
        Some(ObjectKind::Adapter)
    ) {
        d.release(state, None, adapter);
    }
}

pub(super) fn create_d3d11_swapchain(
    state: &ServicesState,
    memory: &mut GuestMemory,
    queue: crate::graphics::GraphicsHandle,
    desc_addr: u64,
    device: u64,
    adapter: u64,
) -> Result<u64, u64> {
    let mut d = state.dxgi.lock().expect("DXGI state");
    let factory = d
        .live(adapter)
        .filter(|obj| matches!(obj.kind, ObjectKind::Adapter))
        .and_then(|obj| obj.parent)
        .ok_or(DXGI_ERROR_INVALID_CALL)?;
    swapchain::create_d3d11_swapchain(&mut d, state, memory, queue, desc_addr, device, factory)
}

pub(super) fn release_d3d11_surface(state: &ServicesState, surface: u64) {
    let released = {
        let mut d = state.dxgi.lock().expect("DXGI state");
        if matches!(
            d.live(surface).map(|object| &object.kind),
            Some(ObjectKind::Surface(_))
        ) {
            d.release(state, None, surface);
        }
        std::mem::take(&mut d.released_d3d11_devices)
    };
    finish_device_releases(state, released);
}

pub(super) fn release_d3d11_swapchain(state: &ServicesState, swapchain: u64) {
    let released = {
        let mut d = state.dxgi.lock().expect("DXGI state");
        if matches!(
            d.live(swapchain).map(|object| &object.kind),
            Some(ObjectKind::SwapChain(_))
        ) {
            d.release(state, None, swapchain);
        }
        std::mem::take(&mut d.released_d3d11_devices)
    };
    finish_device_releases(state, released);
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    for (name, has_flags) in [
        ("CreateDXGIFactory", false),
        ("CreateDXGIFactory1", false),
        ("CreateDXGIFactory2", true),
    ] {
        let shared = Arc::clone(state);
        registry.register_with_status(
            "dxgi.dll",
            name,
            ServiceStatus::Partial,
            move |args: &Win64Args, _: &mut CpuState, memory: &mut GuestMemory| {
                let mut d = shared.dxgi.lock().expect("DXGI state");
                let (flags, iid, output) = if has_flags {
                    (args.rcx as u32, args.rdx, args.r8)
                } else {
                    (0, args.rcx, args.rdx)
                };
                Ok::<u64, ExitReason>(create_factory(&mut d, &shared, memory, flags, iid, output))
            },
        );
    }
    let common = [
        expose(registry, "QueryInterface", state, query_interface),
        expose(registry, "AddRef", state, add_ref),
        expose(registry, "Release", state, release),
        expose(registry, "SetPrivateData", state, unsupported),
        expose(registry, "SetPrivateDataInterface", state, unsupported),
        expose(registry, "GetPrivateData", state, unsupported),
        expose(registry, "GetParent", state, get_parent),
    ];
    let mut factory = common.to_vec();
    // IDXGIFactory through IDXGIFactory5.
    for (name, method) in [
        ("EnumAdapters", enum_adapters as Method),
        ("MakeWindowAssociation", make_window_association),
        ("GetWindowAssociation", get_window_association),
        ("CreateSwapChain", swapchain::create_swapchain),
        ("CreateSoftwareAdapter", unsupported),
        ("EnumAdapters1", enum_adapters),
        ("IsCurrent", is_current),
        ("IsWindowedStereoEnabled", stereo_disabled),
    ] {
        factory.push(expose(registry, name, state, method));
    }
    factory.push(swapchain::expose_create_swapchain_for_hwnd(registry, state));
    for (name, method) in [
        ("CreateSwapChainForCoreWindow", unsupported as Method),
        ("GetSharedResourceAdapterLuid", unsupported),
        ("RegisterStereoStatusWindow", unsupported),
        ("RegisterStereoStatusEvent", unsupported),
        ("UnregisterStereoStatus", unsupported),
        ("RegisterOcclusionStatusWindow", unsupported),
        ("RegisterOcclusionStatusEvent", unsupported),
        ("UnregisterOcclusionStatus", unsupported),
        ("CreateSwapChainForComposition", unsupported),
        ("GetCreationFlags", creation_flags),
        ("EnumAdapterByLuid", enum_adapter_by_luid),
        ("EnumWarpAdapter", unsupported),
        ("CheckFeatureSupport", check_feature_support),
    ] {
        factory.push(expose(registry, name, state, method));
    }
    let mut adapter = common.to_vec();
    for (name, method) in [
        ("EnumOutputs", enum_outputs as Method),
        ("AdapterGetDesc", get_adapter_desc),
        ("CheckInterfaceSupport", unsupported),
        ("GetDesc1", get_adapter_desc1),
        ("GetDesc2", get_adapter_desc2),
    ] {
        adapter.push(expose(registry, name, state, method));
    }
    let mut output = common.to_vec();
    output.extend([
        expose(registry, "OutputGetDesc", state, output_desc),
        expose(registry, "GetDisplayModeList", state, display_modes),
        expose_closest_matching_mode(registry, state),
        expose_wait_for_vblank(registry, state),
    ]);
    for (name, method) in [
        ("TakeOwnership", unsupported as Method),
        ("ReleaseOwnership", unsupported),
        ("GetGammaControlCapabilities", unsupported),
        ("SetGammaControl", unsupported),
        ("GetGammaControl", unsupported),
        ("SetDisplaySurface", unsupported),
        ("GetDisplaySurfaceData", unsupported),
        ("GetFrameStatistics", unsupported),
    ] {
        output.push(expose(registry, name, state, method));
    }
    let (swapchain, surface) = swapchain::register(registry, state, common);
    state.dxgi.lock().expect("DXGI state").vtables = Vtables {
        factory,
        adapter,
        output,
        swapchain,
        surface,
    };
}
