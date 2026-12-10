// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest D3D12 device, command and synchronization services. The COM vtable
//! layouts follow the public d3d12.h documentation; the execution of compute
//! work goes through the xenora-dxbc reference interpreter. See
//! docs/runtime/d3d12-dxbc.md for the ABI conventions and honest limits.

use super::ServicesState;
use crate::cpu::{CpuState, ExitReason};
use crate::imports::{ImportRegistry, ServiceStatus, Win64Args};
use crate::memory::GuestMemory;
use crate::root_signature_codec::{Binding, RootSignature};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

mod indirect;
mod pipeline_stream;
mod raytracing;
use indirect::{CommandSignature, IndirectAction, IndirectArgumentKind};

pub(crate) const S_OK: u64 = 0;
pub(crate) const E_INVALIDARG: u64 = 0x8007_0057;
pub(crate) const E_POINTER: u64 = 0x8000_4003;
pub(crate) const E_NOTIMPL: u64 = 0x8000_4001;
pub(crate) const E_NOINTERFACE: u64 = 0x8000_4002;
pub(crate) const E_OUTOFMEMORY: u64 = 0x8007_000e;
pub(crate) const E_FAIL: u64 = 0x8000_4005;
const DXGI_ERROR_NOT_FOUND: u64 = 0x887a_0002;
const MAX_OBJECTS: usize = 4096;

// Resource states of the public documentation.
pub(crate) const STATE_COMMON: u32 = 0;
const STATE_RENDER_TARGET: u32 = 0x4;
const STATE_UNORDERED_ACCESS: u32 = 0x8;
const STATE_NON_PIXEL_SRV: u32 = 0x40;
const STATE_PIXEL_SRV: u32 = 0x80;
const STATE_COPY_DEST: u32 = 0x400;
const STATE_COPY_SOURCE: u32 = 0x200;
const STATE_GENERIC_READ: u32 = 0x1 | 0x2 | 0x40 | 0x80 | 0x200;

// Heap types.
const HEAP_DEFAULT: u32 = 1;
const HEAP_UPLOAD: u32 = 2;
const HEAP_READBACK: u32 = 3;

// Descriptor heap types.
const HEAP_CBV_SRV_UAV: u32 = 0;
const HEAP_SAMPLER: u32 = 1;
const HEAP_RTV: u32 = 2;
const HEAP_DSV: u32 = 3;

fn read_guid(memory: &GuestMemory, address: u64) -> Result<[u8; 16], u64> {
    let mut bytes = [0; 16];
    if address == 0 {
        return Err(E_POINTER);
    }
    memory
        .read_bytes(address, &mut bytes)
        .map_err(|_| E_POINTER)?;
    Ok(bytes)
}

fn put64(memory: &mut GuestMemory, address: u64, value: u64) -> Result<(), u64> {
    if address == 0 {
        return Err(E_POINTER);
    }
    memory.write_u64(address, value).map_err(|_| E_POINTER)
}

fn arg(args: &Win64Args, memory: &GuestMemory, index: usize) -> Result<u64, u64> {
    args.get(index, memory).map_err(|_| E_POINTER)
}

/// The documented IIDs this implementation resolves, in byte order.
pub(crate) const IID_DEVICE: [u8; 16] = [
    0x30, 0x98, 0x98, 0x18, 0x82, 0x1b, 0xe9, 0x4a, 0xb5, 0x6e, 0x0e, 0x43, 0x40, 0x38, 0xe2, 0x0c,
];
const IID_DEBUG: [u8; 16] = [
    0x35, 0x45, 0x44, 0x34, 0x97, 0x82, 0x47, 0x4f, 0xba, 0x63, 0xc5, 0x8a, 0xa5, 0xb1, 0x32, 0x3a,
];
pub(crate) const IID_RESOURCE: [u8; 16] = [
    0xcd, 0x23, 0x64, 0x69, 0x4c, 0x7c, 0xc1, 0x4e, 0x8c, 0x53, 0xbe, 0xeb, 0x01, 0x48, 0x59, 0x20,
];
const IID_FENCE: [u8; 16] = [
    0x04, 0x59, 0x68, 0xa4, 0xcd, 0xfe, 0x94, 0x40, 0x8e, 0xc5, 0x73, 0xf5, 0x60, 0x37, 0xfb, 0x5e,
];
const IID_QUEUE: [u8; 16] = [
    0x5c, 0xe3, 0xec, 0x0e, 0x3c, 0x7a, 0x51, 0x42, 0x8e, 0x22, 0x72, 0xa5, 0xbe, 0x04, 0xf8, 0x12,
];
const IID_ALLOCATOR: [u8; 16] = [
    0x02, 0x64, 0x02, 0x61, 0x62, 0x90, 0x38, 0x40, 0xa5, 0x7b, 0x45, 0xee, 0x1a, 0x57, 0x96, 0xa9,
];
const IID_COMMAND_LIST: [u8; 16] = [
    0x6a, 0x6e, 0x27, 0x5b, 0x86, 0xbd, 0x19, 0x4d, 0xbf, 0x52, 0xb5, 0xe5, 0x44, 0x98, 0x7f, 0x29,
];
const IID_ROOT_SIG: [u8; 16] = [
    0x7a, 0x91, 0x54, 0xc5, 0x9a, 0x53, 0xf0, 0x4e, 0x83, 0x38, 0x84, 0xdb, 0xd7, 0x35, 0x44, 0x22,
];
const IID_PSO: [u8; 16] = [
    0x1f, 0xc7, 0x5a, 0x76, 0xe9, 0xb0, 0x53, 0x49, 0xa8, 0x80, 0x4b, 0xb4, 0x24, 0x22, 0x36, 0x99,
];
const IID_HEAP: [u8; 16] = [
    0x1b, 0x81, 0x2f, 0x8e, 0x27, 0x45, 0x47, 0x42, 0x9e, 0x76, 0x3d, 0x4c, 0x8b, 0xbd, 0x1e, 0x8b,
];
const IID_COMMAND_SIGNATURE: [u8; 16] = [
    0x7c, 0x79, 0x6a, 0xc3, 0x80, 0xec, 0x0a, 0x4f, 0x89, 0x85, 0xa7, 0xb2, 0x47, 0x50, 0x82, 0xd1,
];
const IID_DEVICE5: [u8; 16] = [
    0x3b, 0x17, 0x4f, 0x8b, 0xea, 0x2f, 0x80, 0x4b, 0x8f, 0x58, 0x43, 0x07, 0x19, 0x1a, 0xb9, 0x5d,
];
const IID_DEVICE6: [u8; 16] = [
    0x1b, 0x22, 0x0b, 0xc7, 0xe4, 0x40, 0x17, 0x4a, 0x89, 0xaf, 0x02, 0x5a, 0x07, 0x27, 0xa6, 0xdc,
];
const IID_DEVICE7: [u8; 16] = [
    0x53, 0x4b, 0x01, 0x5c, 0xa1, 0x68, 0x9b, 0x4b, 0x8b, 0xd1, 0xdd, 0x60, 0x46, 0xb9, 0x35, 0x8b,
];
const IID_COMMAND_LIST4: [u8; 16] = [
    0x8e, 0x31, 0x54, 0x87, 0xa9, 0xd3, 0x41, 0x45, 0x98, 0xcf, 0x64, 0x5b, 0x50, 0xdc, 0x48, 0x74,
];
const IID_COMMAND_LIST5: [u8; 16] = [
    0x59, 0x08, 0x05, 0x55, 0x24, 0x40, 0x4c, 0x47, 0x87, 0xf5, 0x64, 0x72, 0xea, 0xee, 0x44, 0xea,
];
const IID_COMMAND_LIST6: [u8; 16] = [
    0x90, 0x78, 0x82, 0xc3, 0x48, 0xe5, 0xfa, 0x4c, 0x96, 0xcf, 0x56, 0x89, 0xa9, 0x37, 0x0f, 0x80,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Iface {
    Debug,
    Device,
    Resource,
    Fence,
    Queue,
    Allocator,
    CommandList,
    RootSig,
    Pso,
    Heap,
    CommandSignature,
    Device5,
    Device6,
    Device7,
    CommandList4,
    CommandList5,
    CommandList6,
}

impl Iface {
    const ALL: &'static [Iface] = &[
        Iface::Debug,
        Iface::Device,
        Iface::Resource,
        Iface::Fence,
        Iface::Queue,
        Iface::Allocator,
        Iface::CommandList,
        Iface::RootSig,
        Iface::Pso,
        Iface::Heap,
        Iface::CommandSignature,
        Iface::Device5,
        Iface::Device6,
        Iface::Device7,
        Iface::CommandList4,
        Iface::CommandList5,
        Iface::CommandList6,
    ];

    fn iid(self) -> [u8; 16] {
        match self {
            Iface::Debug => IID_DEBUG,
            Iface::Device => IID_DEVICE,
            Iface::Resource => IID_RESOURCE,
            Iface::Fence => IID_FENCE,
            Iface::Queue => IID_QUEUE,
            Iface::Allocator => IID_ALLOCATOR,
            Iface::CommandList => IID_COMMAND_LIST,
            Iface::RootSig => IID_ROOT_SIG,
            Iface::Pso => IID_PSO,
            Iface::Heap => IID_HEAP,
            Iface::CommandSignature => IID_COMMAND_SIGNATURE,
            Iface::Device5 => IID_DEVICE5,
            Iface::Device6 => IID_DEVICE6,
            Iface::Device7 => IID_DEVICE7,
            Iface::CommandList4 => IID_COMMAND_LIST4,
            Iface::CommandList5 => IID_COMMAND_LIST5,
            Iface::CommandList6 => IID_COMMAND_LIST6,
        }
    }

    /// The method names in exact vtable order of the public d3d12.h layout.
    fn methods(self) -> &'static [&'static str] {
        // The device-child chain appends GetDevice; pageable adds nothing.
        match self {
            Iface::Debug => &["QueryInterface", "AddRef", "Release", "EnableDebugLayer"],
            Iface::Device => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "SetName",
                // 7..
                "GetNodeCount",
                "CreateCommandQueue",
                "CreateCommandAllocator",
                "CreateGraphicsPipelineState",
                "CreateComputePipelineState",
                "CreateCommandList",
                "CheckFeatureSupport",
                "CreateDescriptorHeap",
                "GetDescriptorHandleIncrementSize",
                "CreateRootSignature",
                "CreateConstantBufferView",
                "CreateShaderResourceView",
                "CreateUnorderedAccessView",
                "CreateRenderTargetView",
                "CreateDepthStencilView",
                "CreateSampler",
                "CopyDescriptors",
                "CopyDescriptorsSimple",
                "GetResourceAllocationInfo",
                "GetCustomHeapProperties",
                "CreateCommittedResource",
                "CreateHeap",
                "CreatePlacedResource",
                "CreateReservedResource",
                "CreateSharedHandle",
                "OpenSharedHandle",
                "OpenSharedHandleByName",
                "MakeResident",
                "Evict",
                "CreateFence",
                "GetDeviceRemovedReason",
                "GetCopyableFootprints",
                "CreateQueryHeap",
                "SetStablePowerState",
                "CreateCommandSignature",
                "GetResourceTiling",
                "GetAdapterLuid",
            ],
            Iface::Resource => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "SetName",
                "GetDevice",
                // 8..
                "Map",
                "Unmap",
                "GetDesc",
                "GetGPUVirtualAddress",
                "WriteToSubresource",
                "ReadFromSubresource",
                "GetHeapProperties",
            ],
            Iface::Fence => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "SetName",
                "GetDevice",
                // 8..
                "GetCompletedValue",
                "SetEventOnCompletion",
                "Signal",
            ],
            Iface::Queue => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "SetName",
                "GetDevice",
                // 8..
                "UpdateTileMappings",
                "CopyTileMappings",
                "ExecuteCommandLists",
                "SetMarker",
                "BeginEvent",
                "EndEvent",
                "Signal",
                "Wait",
                "GetTimestampFrequency",
                "GetClockCalibration",
                "GetDesc",
            ],
            Iface::Allocator => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "SetName",
                "GetDevice",
                // 8
                "Reset",
            ],
            Iface::CommandList => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "SetName",
                "GetDevice",
                // 8..
                "GetType",
                "Close",
                "Reset",
                "ClearState",
                "DrawInstanced",
                "DrawIndexedInstanced",
                "Dispatch",
                "CopyBufferRegion",
                "CopyTextureRegion",
                "CopyResource",
                "CopyTiles",
                "ResolveSubresource",
                "IASetPrimitiveTopology",
                "RSSetViewports",
                "RSSetScissorRects",
                "OMSetBlendFactor",
                "OMSetStencilRef",
                "SetPipelineState",
                "ResourceBarrier",
                "ExecuteBundle",
                "SetDescriptorHeaps",
                "SetComputeRootSignature",
                "SetGraphicsRootSignature",
                "SetComputeRootDescriptorTable",
                "SetGraphicsRootDescriptorTable",
                "SetComputeRoot32BitConstant",
                "SetGraphicsRoot32BitConstant",
                "SetComputeRoot32BitConstants",
                "SetGraphicsRoot32BitConstants",
                "SetComputeRootConstantBufferView",
                "SetGraphicsRootConstantBufferView",
                "SetComputeRootShaderResourceView",
                "SetGraphicsRootShaderResourceView",
                "SetComputeRootUnorderedAccessView",
                "SetGraphicsRootUnorderedAccessView",
                "IASetIndexBuffer",
                "IASetVertexBuffers",
                "SOSetTargets",
                "OMSetRenderTargets",
                "ClearDepthStencilView",
                "ClearRenderTargetView",
                "ClearUnorderedAccessViewUint",
                "ClearUnorderedAccessViewFloat",
                "DiscardResource",
                "BeginQuery",
                "EndQuery",
                "ResolveQueryData",
                "SetPredication",
                "SetMarker",
                "BeginEvent",
                "EndEvent",
                "ExecuteIndirect",
            ],
            Iface::RootSig => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "SetName",
                "GetDevice",
            ],
            Iface::Pso => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "SetName",
                "GetDevice",
                // 8
                "GetCachedBlob",
            ],
            Iface::Heap => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "SetName",
                "GetDevice",
                // 8..
                "GetDesc",
                "GetCPUDescriptorHandleForHeapStart",
                "GetGPUDescriptorHandleForHeapStart",
            ],
            Iface::CommandSignature => &[
                "QueryInterface",
                "AddRef",
                "Release",
                "GetPrivateData",
                "SetPrivateData",
                "SetPrivateDataInterface",
                "SetName",
                "GetDevice",
            ],
            Iface::Device5 | Iface::Device6 | Iface::Device7 => Iface::Device.methods(),
            Iface::CommandList4 | Iface::CommandList5 | Iface::CommandList6 => {
                Iface::CommandList.methods()
            }
        }
    }
}

const DEVICE1_METHODS: &[&str] = &[
    "CreatePipelineLibrary",
    "SetEventOnMultipleFenceCompletion",
    "SetResidencyPriority",
];
const DEVICE2_METHODS: &[&str] = &["CreatePipelineState"];
const DEVICE3_METHODS: &[&str] = &[
    "OpenExistingHeapFromAddress",
    "OpenExistingHeapFromFileMapping",
    "EnqueueMakeResident",
];
const DEVICE4_METHODS: &[&str] = &[
    "CreateCommandList1",
    "CreateProtectedResourceSession",
    "CreateCommittedResource1",
    "CreateHeap1",
    "CreateReservedResource1",
    "GetResourceAllocationInfo1",
];
const DEVICE5_METHODS: &[&str] = &[
    "CreateLifetimeTracker",
    "RemoveDevice",
    "EnumerateMetaCommands",
    "EnumerateMetaCommandParameters",
    "CreateMetaCommand",
    "CreateStateObject",
    "GetRaytracingAccelerationStructurePrebuildInfo",
    "CheckDriverMatchingIdentifier",
];
const DEVICE6_METHODS: &[&str] = &["SetBackgroundProcessingMode"];
const DEVICE7_METHODS: &[&str] = &["AddToStateObject", "CreateProtectedResourceSession1"];

const COMMAND_LIST1_METHODS: &[&str] = &[
    "AtomicCopyBufferUINT",
    "AtomicCopyBufferUINT64",
    "OMSetDepthBounds",
];
const COMMAND_LIST2_METHODS: &[&str] = &[
    "SetSamplePositions",
    "ResolveSubresourceRegion",
    "SetViewInstanceMask",
];
const COMMAND_LIST3_METHODS: &[&str] = &[
    "WriteBufferImmediate",
    "SetProtectedResourceSession",
    "BeginRenderPass",
    "EndRenderPass",
    "InitializeMetaCommand",
    "ExecuteMetaCommand",
];
const COMMAND_LIST4_METHODS: &[&str] = &[
    "BuildRaytracingAccelerationStructure",
    "EmitRaytracingAccelerationStructurePostbuildInfo",
    "CopyRaytracingAccelerationStructure",
    "SetPipelineState1",
    "DispatchRays",
];
const COMMAND_LIST5_METHODS: &[&str] = &["RSSetShadingRate", "RSSetShadingRateImage"];
const COMMAND_LIST6_METHODS: &[&str] = &["DispatchMesh"];

fn interface_methods(interface: Iface) -> Vec<&'static str> {
    let mut methods = interface.methods().to_vec();
    match interface {
        Iface::Device5 | Iface::Device6 | Iface::Device7 => {
            methods.extend_from_slice(DEVICE1_METHODS);
            methods.extend_from_slice(DEVICE2_METHODS);
            methods.extend_from_slice(DEVICE3_METHODS);
            methods.extend_from_slice(DEVICE4_METHODS);
            methods.extend_from_slice(DEVICE5_METHODS);
            if interface != Iface::Device5 {
                methods.extend_from_slice(DEVICE6_METHODS);
            }
            if interface == Iface::Device7 {
                methods.extend_from_slice(DEVICE7_METHODS);
            }
        }
        Iface::CommandList4 | Iface::CommandList5 | Iface::CommandList6 => {
            methods.extend_from_slice(COMMAND_LIST1_METHODS);
            methods.extend_from_slice(COMMAND_LIST2_METHODS);
            methods.extend_from_slice(COMMAND_LIST3_METHODS);
            methods.extend_from_slice(COMMAND_LIST4_METHODS);
            if interface != Iface::CommandList4 {
                methods.extend_from_slice(COMMAND_LIST5_METHODS);
            }
            if interface == Iface::CommandList6 {
                methods.extend_from_slice(COMMAND_LIST6_METHODS);
            }
        }
        _ => {}
    }
    methods
}

/// A committed resource with its backing bytes and barrier state.
pub(crate) struct Resource {
    pub heap_type: u32,
    pub dimension_buffer: bool,
    pub width: u64,
    pub height: u32,
    pub depth_or_array_size: u16,
    pub mip_levels: u16,
    pub format: u32,
    pub bytes: Vec<u8>,
    pub state: u32,
    /// The synthetic GPU virtual address, 256-aligned.
    pub gpuva: u64,
    /// Guest memory backing the mapped view, when upload/readback.
    pub mapping: Option<(u64, u64)>,
}

struct Device {
    debug: bool,
    next_gpuva: u64,
    /// Shadow xenora-graphics device backing DXGI presentation, created lazily
    /// when a swapchain first binds a queue of this device.
    graphics_device: Option<crate::graphics::GraphicsHandle>,
}

struct Fence {
    value: u64,
    waits: Vec<(u64, u64)>,
}

struct Allocator {
    in_use: bool,
    pending: bool,
}

struct CmdList {
    allocator: u64,
    closed: bool,
    commands: Vec<Command>,
    pso: Option<u64>,
    constants: BTreeMap<u32, Vec<u32>>,
    tables: BTreeMap<u32, u64>,
}

#[derive(Clone)]
enum Command {
    Barrier(Vec<(u64, u32, u32)>),
    CopyBuffer {
        dst: u64,
        dst_offset: u64,
        src: u64,
        src_offset: u64,
        size: u64,
    },
    CopyResource {
        dst: u64,
        src: u64,
    },
    BuildAccelerationStructure {
        desc: u64,
    },
    EmitAccelerationStructurePostbuildInfo {
        desc: u64,
        count: u32,
        sources: u64,
    },
    CopyAccelerationStructure {
        dst: u64,
        src: u64,
        mode: u32,
    },
    Dispatch {
        x: u32,
        y: u32,
        z: u32,
    },
    DispatchMesh {
        x: u32,
        y: u32,
        z: u32,
    },
    SetPipeline(u64),
    SetComputeRoot(#[allow(dead_code)] u64),
    DescriptorHeaps(Vec<u64>),
    SetConstant {
        index: u32,
        value: u32,
        offset: u32,
    },
    SetConstants {
        index: u32,
        values: Vec<u32>,
        offset: u32,
    },
    SetTable {
        index: u32,
        handle: u64,
    },
    SetDirect {
        kind: u32,
        index: u32,
        gpuva: u64,
    },
    SetGraphicsConstants {
        index: u32,
        values: Vec<u32>,
        offset: u32,
    },
    VertexBuffers {
        start_slot: u32,
        /// (gpuva, size bytes, stride bytes) per bound slot.
        views: Vec<(u64, u32, u32)>,
    },
    Topology(u32),
    Viewports(Vec<[f32; 6]>),
    RenderTargets {
        handles: Vec<u64>,
    },
    ClearRenderTarget {
        handle: u64,
        color: [f32; 4],
    },
    Draw {
        vertices: u32,
        start: u32,
    },
    DrawIndexed {
        indices: u32,
        start_index: u32,
        base_vertex: i32,
    },
    IndexBuffer(Option<(u64, u32, u32)>),
    ExecuteIndirect {
        signature: u64,
        max_commands: u32,
        argument_buffer: u64,
        argument_offset: u64,
        count_buffer: u64,
        count_offset: u64,
    },
    CopyTexture {
        dst_resource: u64,
        dst_buffer: bool,
        footprint: (u64, u32, u32, u32),
        src_resource: u64,
        src_buffer: bool,
        src_footprint: (u64, u32, u32, u32),
    },
}

/// Decoded texture copy location: resource, linear-buffer flag and the
/// placed-footprint tuple (offset, width, height, row pitch).
type CopyLocation = (u64, bool, (u64, u32, u32, u32));

struct Queue {
    /// Owning device COM address, used to pair the shadow graphics queue with
    /// the device's shadow graphics device.
    device: u64,
    /// Shadow xenora-graphics queue backing DXGI presentation, created lazily.
    graphics_queue: Option<crate::graphics::GraphicsHandle>,
}

struct DescHeap {
    heap_type: u32,
    count: u32,
    shader_visible: bool,
    entries: BTreeMap<u32, View>,
}

#[derive(Clone)]
struct View {
    resource: u64,
    kind: u32,
    format: u32,
}

type ReferenceTlasInputs = (Vec<u64>, Vec<xenora_ref::raytracing::Instance>);

struct D3d12RayBackend {
    software: Arc<Mutex<xenora_ref::raytracing::SoftwareBackend>>,
    tlas: u64,
}

impl std::fmt::Debug for D3d12RayBackend {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("D3d12RayBackend")
            .field("tlas", &self.tlas)
            .finish_non_exhaustive()
    }
}

impl xenora_dxil::interp::RayQueryBackend for D3d12RayBackend {
    fn trace_closest(
        &self,
        binding: usize,
        ray: &xenora_dxil::interp::RayQueryRay,
    ) -> Result<Option<xenora_dxil::interp::RayQueryHit>, String> {
        use xenora_ref::raytracing::{Backend, Ray, TraceOptions};
        if binding != 0 {
            return Err("only acceleration-structure binding zero is admitted".to_owned());
        }
        let input = Ray {
            origin: ray.origin,
            direction: ray.direction,
            t_min: ray.t_min,
            t_max: ray.t_max,
            mask: u8::try_from(ray.mask).map_err(|_| "ray mask outside u8".to_owned())?,
        };
        let hit = self
            .software
            .lock()
            .map_err(|_| "software raytracing lock".to_owned())?
            .trace(self.tlas, &[input], TraceOptions::default())
            .map_err(|error| error.to_string())?
            .remove(0);
        Ok(hit.map(|hit| xenora_dxil::interp::RayQueryHit {
            distance: hit.distance,
            primitive_id: hit.primitive_id,
            instance_id: hit.instance_id,
            barycentric: hit.barycentric,
        }))
    }

    fn trace_candidates(
        &self,
        binding: usize,
        ray: &xenora_dxil::interp::RayQueryRay,
    ) -> Result<Vec<xenora_dxil::interp::RayQueryCandidate>, String> {
        use xenora_ref::raytracing::Ray;
        if binding != 0 {
            return Err("only acceleration-structure binding zero is admitted".to_owned());
        }
        let input = Ray {
            origin: ray.origin,
            direction: ray.direction,
            t_min: ray.t_min,
            t_max: ray.t_max,
            mask: u8::try_from(ray.mask).map_err(|_| "ray mask outside u8".to_owned())?,
        };
        Ok(self
            .software
            .lock()
            .map_err(|_| "software raytracing lock".to_owned())?
            .trace_candidates(self.tlas, &input)
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|candidate| xenora_dxil::interp::RayQueryCandidate {
                hit: xenora_dxil::interp::RayQueryHit {
                    distance: candidate.hit.distance,
                    primitive_id: candidate.hit.primitive_id,
                    instance_id: candidate.hit.instance_id,
                    barycentric: candidate.hit.barycentric,
                },
                opaque: candidate.opaque,
            })
            .collect())
    }
}

#[derive(Clone)]
pub struct MeshPipeline {
    /// Optional amplification stage of the bounded mesh pipeline.
    pub amplification: Option<xenora_dxil::dxil::Module>,
    /// Mesh stage of the bounded mesh pipeline.
    pub mesh: xenora_dxil::dxil::Module,
    /// Pixel stage of the bounded mesh pipeline.
    pub pixel: xenora_dxil::dxil::Module,
}

/// Narrow injectable execution backend for the bounded empty-root mesh profile.
/// The CPU interpreter remains the default when no backend is installed.
/// Owned RGBA8 texture/sampler heap inputs for the bounded native mesh backend.
/// Texture entries must be contiguous RGBA8 shader-resource views; every sampler
/// entry is the bounded nearest/clamp sampler accepted by this service.
pub struct MeshHeapResources {
    /// Contiguous RGBA8 texture2D entries as (width, height, texels).
    pub textures: Vec<(usize, usize, Vec<u8>)>,
    /// Number of nearest/clamp sampler entries in the heap.
    pub sampler_count: usize,
}

/// Injectable execution backend for the bounded mesh profile. Production
/// installs the native Metal implementation from `xenora-metal` through the
/// CLI; the deterministic CPU reference remains the default and the
/// validation backend when no backend is installed.
pub trait MeshExecutionBackend: Send + Sync {
    fn render_mesh(
        &self,
        pipeline: &MeshPipeline,
        groups: [u32; 3],
        width: usize,
        height: usize,
        initial: &[u8],
        heaps: Option<&MeshHeapResources>,
    ) -> Result<Vec<u8>, String>;
}

/// One neutral top-level instance description for the bounded native compute
/// raytracing profile.
#[derive(Clone, Copy, Debug)]
pub struct ComputeRayInstance {
    pub transform: [[f32; 4]; 3],
    pub structure_index: u32,
    pub mask: u32,
}

/// Decoded triangle scene input for the bounded native compute backend. It is
/// derived from the service's current CPU-reference acceleration-structure
/// state, including completed refits and TLAS updates. This is a neutral host
/// contract, not a DXR or Xbox layout.
pub struct ComputeRayScene {
    /// Bottom-level triangle geometry and opaque flag per BLAS, in BLAS order.
    pub blas: Vec<(Vec<[[f32; 3]; 3]>, bool)>,
    /// Top-level instances referencing the BLAS list.
    pub instances: Vec<ComputeRayInstance>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ComputeBackendOutcome {
    Executed,
    Unsupported,
}

/// Narrow injectable execution backend for the bounded one-dimensional DXIL
/// compute ABI. Unsupported profiles explicitly defer to the CPU reference;
/// execution errors remain errors.
pub trait ComputeExecutionBackend: Send + Sync {
    fn execute_compute(
        &self,
        module: &xenora_dxil::dxil::Module,
        groups: [u32; 3],
        bindings: &mut xenora_dxil::interp::Bindings,
        ray_scene: Option<&ComputeRayScene>,
    ) -> Result<ComputeBackendOutcome, String>;
}

/// Aggregate execution evidence for the D3D12 service. Every dispatch and mesh
/// render is classified exactly once: native execution committed output,
/// reference execution committed output because no native backend is
/// installed, or reference execution committed output because the workload is
/// outside the installed backend's bounded native profile. CPU execution is
/// never reported as native GPU execution.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ExecutionEvidence {
    /// Mesh renders committed by the native backend.
    pub mesh_native: u64,
    /// Mesh renders committed by the CPU reference with no backend installed.
    pub mesh_reference: u64,
    /// Mesh renders committed by the CPU reference because the installed
    /// backend does not cover the bound descriptor-heap shape.
    pub mesh_reference_fallback: u64,
    /// Compute dispatches committed by the native backend.
    pub compute_native: u64,
    /// Compute dispatches committed by the CPU reference with no backend
    /// installed.
    pub compute_reference: u64,
    /// Compute dispatches committed by the CPU reference after the installed
    /// backend explicitly declined the workload profile.
    pub compute_reference_fallback: u64,
}

impl ExecutionEvidence {
    /// One-line evidence summary for diagnostics.
    pub fn evidence_line(&self) -> String {
        format!(
            "mesh native={} reference={} reference-fallback={}; compute native={} reference={} reference-fallback={}",
            self.mesh_native,
            self.mesh_reference,
            self.mesh_reference_fallback,
            self.compute_native,
            self.compute_reference,
            self.compute_reference_fallback,
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct GeometryState {
    flags: u32,
    transform_present: bool,
    index_format: u32,
    vertex_format: u32,
    index_count: u32,
    vertex_count: u32,
    vertex_stride: u64,
    indices: Vec<u32>,
}

#[derive(Clone)]
struct AccelerationStructure {
    ty: u32,
    elements: u64,
    triangles: Vec<[[f32; 3]; 3]>,
    instances: Vec<raytracing::Instance>,
    compacted: bool,
    allow_update: bool,
    input_count: u32,
    opaque: bool,
    geometries: Vec<GeometryState>,
}

struct Pso {
    compute: bool,
    root: u64,
    shader: Vec<u8>,
    compute_dxil: Option<xenora_dxil::dxil::Module>,
    /// Graphics pipeline state; empty `vs` marks the compute-only form.
    vs: Vec<u8>,
    ps: Vec<u8>,
    input_elements: Vec<InputElement>,
    num_rts: u32,
    rtv_format: u32,
    cull_mode: u32,
    front_ccw: bool,
    write_mask: u8,
    mesh_pipeline: Option<MeshPipeline>,
}

/// One decoded input-assembler element of a graphics pipeline.
#[derive(Clone)]
struct InputElement {
    semantic: String,
    semantic_index: u32,
    format: u32,
    slot: u32,
    offset: u32,
}

enum Kind {
    Debug,
    Device(Device),
    Resource(Resource),
    Fence(Fence),
    Queue(Queue),
    Allocator(Allocator),
    CmdList(Box<CmdList>),
    RootSig(RootSignature),
    Pso(Box<Pso>),
    Heap(DescHeap),
    CommandSignature(CommandSignature),
    DeviceAlias(u64),
    CommandListAlias(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum KindDiscriminant {
    Device,
    CommandList,
    Other,
}

struct Object {
    interface: Iface,
    kind: Kind,
    refs: u32,
}

impl Object {
    fn kind_discriminant(&self) -> KindDiscriminant {
        match self.kind {
            Kind::Device(_) | Kind::DeviceAlias(_) => KindDiscriminant::Device,
            Kind::CmdList(_) | Kind::CommandListAlias(_) => KindDiscriminant::CommandList,
            _ => KindDiscriminant::Other,
        }
    }
}

#[derive(Default)]
pub(crate) struct D3d12 {
    heap: Option<u64>,
    objects: BTreeMap<u64, Object>,
    acceleration_structures: BTreeMap<u64, AccelerationStructure>,
    software_raytracing: Arc<Mutex<xenora_ref::raytracing::SoftwareBackend>>,
    mesh_backend: Option<Arc<dyn MeshExecutionBackend>>,
    compute_backend: Option<Arc<dyn ComputeExecutionBackend>>,
    software_blas: BTreeMap<u64, u64>,
    software_tlas: BTreeMap<u64, u64>,
    vtables: BTreeMap<Iface, Vec<u64>>,
    evidence: ExecutionEvidence,
    /// Shadow xenora-graphics handles whose owning D3D12 object reached zero
    /// references. They are destroyed after the state lock is dropped because
    /// the lock order is graphics-before-d3d12, never the reverse.
    pending_shadows: Vec<(crate::graphics::GraphicsHandle, bool)>,
}

impl D3d12 {
    fn live(&self, address: u64) -> Option<&Object> {
        self.objects.get(&address).filter(|object| object.refs != 0)
    }

    fn live_mut(&mut self, address: u64) -> Option<&mut Object> {
        self.objects
            .get_mut(&address)
            .filter(|object| object.refs != 0)
    }

    fn kind<T>(&self, address: u64, pick: impl Fn(&Kind) -> Option<&T>) -> Result<&T, u64> {
        self.live(address)
            .and_then(|object| pick(&object.kind))
            .ok_or(E_INVALIDARG)
    }

    fn allocate_identity(
        &mut self,
        memory: &mut GuestMemory,
        interface: Iface,
    ) -> Result<u64, u64> {
        let table = self.vtables.get(&interface).ok_or(E_NOTIMPL)?;
        let heap = match self.heap {
            Some(heap) if memory.has_heap(heap) => heap,
            Some(_) => return Err(E_OUTOFMEMORY),
            None => {
                let heap = memory.create_private_heap(0).ok_or(E_OUTOFMEMORY)?;
                self.heap = Some(heap);
                heap
            }
        };
        let address = memory
            .map_heap_allocation(heap, 8 + table.len() * 8)
            .map_err(|_| E_OUTOFMEMORY)?;
        let mut bytes = Vec::with_capacity(8 + table.len() * 8);
        bytes.extend_from_slice(&(address + 8).to_le_bytes());
        for method in table {
            bytes.extend_from_slice(&method.to_le_bytes());
        }
        if memory.write_bytes(address, &bytes).is_err() {
            memory.release_heap_allocation(heap, address);
            return Err(E_OUTOFMEMORY);
        }
        Ok(address)
    }

    fn create(
        &mut self,
        memory: &mut GuestMemory,
        interface: Iface,
        kind: Kind,
    ) -> Result<u64, u64> {
        if self.objects.len() >= MAX_OBJECTS {
            return Err(E_OUTOFMEMORY);
        }
        let address = self.allocate_identity(memory, interface)?;
        self.objects.insert(
            address,
            Object {
                interface,
                kind,
                refs: 1,
            },
        );
        Ok(address)
    }
}

impl D3d12 {
    fn canonical(&self, address: u64) -> u64 {
        match self.live(address).map(|object| &object.kind) {
            Some(Kind::DeviceAlias(target) | Kind::CommandListAlias(target)) => *target,
            _ => address,
        }
    }

    fn create_alias(
        &mut self,
        memory: &mut GuestMemory,
        interface: Iface,
        target: u64,
    ) -> Result<u64, u64> {
        let kind = match interface {
            Iface::Device5 | Iface::Device6 | Iface::Device7 => Kind::DeviceAlias(target),
            Iface::CommandList4 | Iface::CommandList5 | Iface::CommandList6 => {
                Kind::CommandListAlias(target)
            }
            _ => return Err(E_INVALIDARG),
        };
        self.add_ref(target);
        match self.create(memory, interface, kind) {
            Ok(alias) => Ok(alias),
            Err(error) => {
                self.release(memory, target);
                Err(error)
            }
        }
    }

    fn add_ref(&mut self, address: u64) -> u64 {
        if let Some(object) = self.live_mut(address) {
            object.refs = object.refs.saturating_add(1);
            object.refs as u64
        } else {
            0
        }
    }

    fn release(&mut self, memory: &mut GuestMemory, address: u64) -> u64 {
        let alias_target = match self.live(address).map(|object| &object.kind) {
            Some(Kind::DeviceAlias(target) | Kind::CommandListAlias(target)) => Some(*target),
            _ => None,
        };
        let Some(object) = self.live_mut(address) else {
            return 0;
        };
        object.refs = object.refs.saturating_sub(1);
        let refs = object.refs;
        if refs == 0 {
            let object = self.objects.remove(&address).expect("live object");
            match object.kind {
                Kind::Device(device) => {
                    if let Some(handle) = device.graphics_device {
                        self.pending_shadows.push((handle, false));
                    }
                }
                Kind::Queue(queue) => {
                    if let Some(handle) = queue.graphics_queue {
                        self.pending_shadows.push((handle, true));
                    }
                }
                _ => {}
            }
            if let Some(heap) = self.heap {
                memory.release_heap_allocation(heap, address);
            }
        }
        if refs == 0
            && let Some(target) = alias_target
        {
            self.release(memory, target);
        }
        refs as u64
    }

    fn query_interface(
        &mut self,
        memory: &mut GuestMemory,
        object: u64,
        iid: u64,
        out: u64,
    ) -> Result<u64, u64> {
        put64(memory, out, 0)?;
        let id = read_guid(memory, iid)?;
        self.live(object).ok_or(E_INVALIDARG)?;
        const IID_IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
        if id == IID_IUNKNOWN {
            self.add_ref(object);
            put64(memory, out, object)?;
            return Ok(S_OK);
        }
        let canonical = self.canonical(object);
        let canonical_kind = self
            .live(canonical)
            .ok_or(E_INVALIDARG)?
            .kind_discriminant();
        match (canonical_kind, id) {
            (KindDiscriminant::Device, IID_DEVICE) => {
                self.add_ref(canonical);
                put64(memory, out, canonical)?;
                Ok(S_OK)
            }
            (KindDiscriminant::Device, IID_DEVICE5) => {
                let alias = self.create_alias(memory, Iface::Device5, canonical)?;
                put64(memory, out, alias)?;
                Ok(S_OK)
            }
            (KindDiscriminant::Device, IID_DEVICE6) => {
                let alias = self.create_alias(memory, Iface::Device6, canonical)?;
                put64(memory, out, alias)?;
                Ok(S_OK)
            }
            (KindDiscriminant::Device, IID_DEVICE7) => {
                let alias = self.create_alias(memory, Iface::Device7, canonical)?;
                put64(memory, out, alias)?;
                Ok(S_OK)
            }
            (KindDiscriminant::CommandList, IID_COMMAND_LIST) => {
                self.add_ref(canonical);
                put64(memory, out, canonical)?;
                Ok(S_OK)
            }
            (KindDiscriminant::CommandList, IID_COMMAND_LIST4) => {
                let alias = self.create_alias(memory, Iface::CommandList4, canonical)?;
                put64(memory, out, alias)?;
                Ok(S_OK)
            }
            (KindDiscriminant::CommandList, IID_COMMAND_LIST5) => {
                let alias = self.create_alias(memory, Iface::CommandList5, canonical)?;
                put64(memory, out, alias)?;
                Ok(S_OK)
            }
            (KindDiscriminant::CommandList, IID_COMMAND_LIST6) => {
                let alias = self.create_alias(memory, Iface::CommandList6, canonical)?;
                put64(memory, out, alias)?;
                Ok(S_OK)
            }
            _ => {
                let obj = self.live(object).ok_or(E_INVALIDARG)?;
                if obj.interface.iid() != id {
                    return Err(E_NOINTERFACE);
                }
                self.add_ref(object);
                put64(memory, out, object)?;
                Ok(S_OK)
            }
        }
    }

    fn invoke(
        &mut self,
        state: &Arc<ServicesState>,
        interface: Iface,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
    ) -> Result<u64, u64> {
        let this = arg(args, memory, 0)?;
        // Universal IUnknown methods.
        match method {
            "QueryInterface" => {
                return self.query_interface(
                    memory,
                    this,
                    arg(args, memory, 1)?,
                    arg(args, memory, 2)?,
                );
            }
            "AddRef" => return Ok(self.add_ref(this)),
            "Release" => return Ok(self.release(memory, this)),
            "GetPrivateData"
            | "SetPrivateData"
            | "SetPrivateDataInterface"
            | "SetName"
            | "GetDevice" => return Ok(S_OK),
            _ => {}
        }
        match (interface, method) {
            (Iface::Debug, "EnableDebugLayer") => {
                for object in self.objects.values_mut() {
                    if let Kind::Device(device) = &mut object.kind {
                        device.debug = true;
                    }
                }
                Ok(S_OK)
            }
            (Iface::Device | Iface::Device5 | Iface::Device6 | Iface::Device7, _) => {
                let canonical = self.canonical(this);
                self.device_invoke(state, method, args, memory, canonical)
            }
            (Iface::Resource, _) => self.resource_invoke(method, args, memory, this),
            (Iface::Fence, _) => self.fence_invoke(state, method, args, memory, this),
            (Iface::Queue, _) => self.queue_invoke(method, args, memory, this),
            (Iface::Allocator, "Reset") => {
                let in_use = self
                    .objects
                    .values()
                    .any(|object| matches!(&object.kind, Kind::CmdList(list) if list.allocator == this && !list.closed));
                let pending = self
                    .kind(this, |kind| match kind {
                        Kind::Allocator(alloc) => Some(alloc),
                        _ => None,
                    })
                    .map(|alloc| alloc.pending)?;
                if in_use || pending {
                    return Err(E_FAIL);
                }
                if let Kind::Allocator(alloc) = &mut self.live_mut(this).ok_or(E_INVALIDARG)?.kind {
                    alloc.in_use = false;
                }
                Ok(S_OK)
            }
            (
                Iface::CommandList
                | Iface::CommandList4
                | Iface::CommandList5
                | Iface::CommandList6,
                _,
            ) => {
                let canonical = self.canonical(this);
                self.cmdlist_invoke(method, args, memory, canonical)
            }
            (Iface::Heap, _) => self.heap_invoke(method, args, memory, this),
            (Iface::Pso, "GetCachedBlob") => Err(E_NOTIMPL),
            _ => Err(E_NOTIMPL),
        }
    }

    fn raytracing_prebuild_info(
        &mut self,
        memory: &mut GuestMemory,
        input: u64,
        output: u64,
    ) -> Result<u64, u64> {
        if input == 0 || output == 0 {
            return Err(E_POINTER);
        }
        let rd32 = |offset: u64| memory.read_u32(input + offset).map_err(|_| E_POINTER);
        let rd64 = |offset: u64| memory.read_u64(input + offset).map_err(|_| E_POINTER);
        let ty = rd32(0)?;
        let flags = rd32(4)?;
        let count = rd32(8)? as usize;
        let layout = rd32(12)?;
        let descs = rd64(16)?;
        if ty > 1 || flags & !0x1f != 0 || count == 0 || count > 4096 || layout > 1 || descs == 0 {
            return Err(E_INVALIDARG);
        }
        let align256 = |value: u64| value.div_ceil(256) * 256;
        let elements = if ty == 0 {
            let instance_bytes = (count as u64).checked_mul(64).ok_or(E_INVALIDARG)?;
            let resource = self.resource_by_gpuva(descs)?;
            let resource = self.kind(resource, |kind| match kind {
                Kind::Resource(resource) => Some(resource),
                _ => None,
            })?;
            let end = (descs - resource.gpuva)
                .checked_add(instance_bytes)
                .ok_or(E_INVALIDARG)?;
            if end > resource.bytes.len() as u64 {
                return Err(E_INVALIDARG);
            }
            count as u64
        } else {
            let mut primitives = 0u64;
            for index in 0..count {
                let geometry = if layout == 0 {
                    descs.checked_add(index as u64 * 56).ok_or(E_INVALIDARG)?
                } else {
                    memory
                        .read_u64(descs + index as u64 * 8)
                        .map_err(|_| E_POINTER)?
                };
                if geometry == 0 {
                    return Err(E_POINTER);
                }
                let geometry_type = memory.read_u32(geometry).map_err(|_| E_POINTER)?;
                let geometry_flags = memory.read_u32(geometry + 4).map_err(|_| E_POINTER)?;
                if geometry_flags & !3 != 0 {
                    return Err(E_INVALIDARG);
                }
                let count_for_geometry = match geometry_type {
                    0 => {
                        let index_count = memory.read_u32(geometry + 24).map_err(|_| E_POINTER)?;
                        let vertex_count = memory.read_u32(geometry + 28).map_err(|_| E_POINTER)?;
                        let vertex_buffer =
                            memory.read_u64(geometry + 40).map_err(|_| E_POINTER)?;
                        let stride = memory.read_u64(geometry + 48).map_err(|_| E_POINTER)?;
                        if vertex_count == 0 || stride == 0 {
                            return Err(E_INVALIDARG);
                        }
                        let resource = self.resource_by_gpuva(vertex_buffer)?;
                        let resource = self.kind(resource, |kind| match kind {
                            Kind::Resource(resource) => Some(resource),
                            _ => None,
                        })?;
                        let bytes = u64::from(vertex_count)
                            .checked_mul(stride)
                            .and_then(|bytes| (vertex_buffer - resource.gpuva).checked_add(bytes))
                            .ok_or(E_INVALIDARG)?;
                        if bytes > resource.bytes.len() as u64 {
                            return Err(E_INVALIDARG);
                        }
                        let vertices = if index_count == 0 {
                            vertex_count
                        } else {
                            index_count
                        };
                        u64::from(vertices / 3).max(1)
                    }
                    1 => {
                        let aabbs = memory.read_u64(geometry + 8).map_err(|_| E_POINTER)?;
                        let aabb_count = memory.read_u64(geometry + 16).map_err(|_| E_POINTER)?;
                        let stride = memory.read_u64(geometry + 24).map_err(|_| E_POINTER)?;
                        if aabb_count == 0 || stride < 32 {
                            return Err(E_INVALIDARG);
                        }
                        let resource = self.resource_by_gpuva(aabbs)?;
                        let resource = self.kind(resource, |kind| match kind {
                            Kind::Resource(resource) => Some(resource),
                            _ => None,
                        })?;
                        let bytes = aabb_count
                            .checked_mul(stride)
                            .and_then(|bytes| (aabbs - resource.gpuva).checked_add(bytes))
                            .ok_or(E_INVALIDARG)?;
                        if bytes > resource.bytes.len() as u64 {
                            return Err(E_INVALIDARG);
                        }
                        aabb_count
                    }
                    _ => return Err(E_NOTIMPL),
                };
                primitives = primitives
                    .checked_add(count_for_geometry)
                    .ok_or(E_INVALIDARG)?;
            }
            primitives
        };
        let result = align256(128 + elements.saturating_mul(64));
        let scratch = align256(256 + elements.saturating_mul(64));
        let update = if flags & 1 != 0 { scratch } else { 0 };
        memory
            .write_u64(output, result)
            .and_then(|_| memory.write_u64(output + 8, scratch))
            .and_then(|_| memory.write_u64(output + 16, update))
            .map_err(|_| E_POINTER)?;
        Ok(S_OK)
    }

    fn device_invoke(
        &mut self,
        state: &Arc<ServicesState>,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
        this: u64,
    ) -> Result<u64, u64> {
        let _ = state;
        let _ = this;
        match method {
            "GetNodeCount" => Ok(1),
            "GetDeviceRemovedReason" => Ok(S_OK),
            "GetDescriptorHandleIncrementSize" => Ok(self.increment(arg(args, memory, 1)? as u32)),
            "CreateFence" => {
                let initial = arg(args, memory, 1)?;
                let out = arg(args, memory, 3)?;
                put64(memory, out, 0)?;
                let fence = self.create(
                    memory,
                    Iface::Fence,
                    Kind::Fence(Fence {
                        value: initial,
                        waits: Vec::new(),
                    }),
                )?;
                put64(memory, out, fence)?;
                Ok(S_OK)
            }
            "CreateCommandQueue" => {
                let out = arg(args, memory, 3)?;
                put64(memory, out, 0)?;
                if arg(args, memory, 1)? == 0 {
                    return Err(E_POINTER);
                }
                let queue = self.create(
                    memory,
                    Iface::Queue,
                    Kind::Queue(Queue {
                        device: this,
                        graphics_queue: None,
                    }),
                )?;
                put64(memory, out, queue)?;
                Ok(S_OK)
            }
            "CreateCommandAllocator" => {
                let out = arg(args, memory, 3)?;
                put64(memory, out, 0)?;
                let alloc = self.create(
                    memory,
                    Iface::Allocator,
                    Kind::Allocator(Allocator {
                        in_use: false,
                        pending: false,
                    }),
                )?;
                put64(memory, out, alloc)?;
                Ok(S_OK)
            }
            "CreateCommandList" => {
                // (nodeMask u32, type u32, allocator, initialPso, riid, out)
                let allocator = arg(args, memory, 3)?;
                let pso = arg(args, memory, 4)?;
                let out = arg(args, memory, 6)?;
                put64(memory, out, 0)?;
                self.kind(allocator, |kind| match kind {
                    Kind::Allocator(alloc) => Some(alloc),
                    _ => None,
                })?;
                let pso_check = if pso != 0 {
                    self.kind(pso, |kind| match kind {
                        Kind::Pso(p) => Some(p),
                        _ => None,
                    })?;
                    Some(pso)
                } else {
                    None
                };
                if let Kind::Allocator(alloc) =
                    &mut self.live_mut(allocator).ok_or(E_INVALIDARG)?.kind
                {
                    alloc.in_use = true;
                }
                let list = self.create(
                    memory,
                    Iface::CommandList,
                    Kind::CmdList(Box::new(CmdList {
                        allocator,
                        closed: false,
                        commands: Vec::new(),
                        pso: pso_check,
                        constants: BTreeMap::new(),
                        tables: BTreeMap::new(),
                    })),
                )?;
                put64(memory, out, list)?;
                Ok(S_OK)
            }
            "CreateCommittedResource" => {
                // (heapProps, flags, desc, initialState, clearValue, riid, out)
                let heap_props = arg(args, memory, 1)?;
                let desc = arg(args, memory, 3)?;
                let initial_state = arg(args, memory, 4)? as u32;
                let out = arg(args, memory, 7)?;
                put64(memory, out, 0)?;
                if heap_props == 0 || desc == 0 {
                    return Err(E_POINTER);
                }
                let heap_type = memory.read_u32(heap_props).map_err(|_| E_POINTER)?;
                if !matches!(heap_type, HEAP_DEFAULT | HEAP_UPLOAD | HEAP_READBACK) {
                    return Err(E_INVALIDARG);
                }
                let dimension = memory.read_u32(desc).map_err(|_| E_POINTER)?;
                let width = memory.read_u64(desc + 8).map_err(|_| E_POINTER)?;
                let height = memory.read_u32(desc + 16).map_err(|_| E_POINTER)?;
                let depth_or_array_size = memory.read_u16(desc + 20).map_err(|_| E_POINTER)?.max(1);
                let mip_levels = memory.read_u16(desc + 22).map_err(|_| E_POINTER)?.max(1);
                let format = memory.read_u32(desc + 24).map_err(|_| E_POINTER)?;
                if dimension != 0 && dimension != 2 {
                    return Err(E_INVALIDARG);
                }
                let size = if dimension == 0 {
                    width
                } else {
                    let mut total = 0u64;
                    for array in 0..u32::from(depth_or_array_size) {
                        let _ = array;
                        for mip in 0..u32::from(mip_levels) {
                            let mip_width = width.checked_shr(mip).unwrap_or(0).max(1);
                            let mip_height = u64::from(height.checked_shr(mip).unwrap_or(0)).max(1);
                            total = total
                                .checked_add(mip_width.saturating_mul(mip_height).saturating_mul(4))
                                .ok_or(E_INVALIDARG)?;
                        }
                    }
                    // These are the uncompressed four-byte formats already
                    // admitted by Xenora's compute/raster service. Other DXGI
                    // formats still allocate four bytes per texel for backward
                    // compatibility with that bounded model.
                    total
                };
                if size == 0 || size > 64 * 1024 * 1024 {
                    return Err(E_INVALIDARG);
                }
                // Documented state rules: upload heaps start GENERIC_READ,
                // readback COPY_DEST; the common state otherwise.
                let state = match heap_type {
                    HEAP_UPLOAD => STATE_GENERIC_READ,
                    HEAP_READBACK => STATE_COPY_DEST,
                    _ => initial_state,
                };
                let device = self.device_mut()?;
                let gpuva = device.next_gpuva;
                device.next_gpuva = device
                    .next_gpuva
                    .saturating_add((size + 0xfff) & !0xfff)
                    .max(0x1000);
                let bytes = vec![0u8; size as usize];
                let resource = self.create(
                    memory,
                    Iface::Resource,
                    Kind::Resource(Resource {
                        heap_type,
                        dimension_buffer: dimension == 0,
                        width,
                        height,
                        depth_or_array_size,
                        mip_levels,
                        format,
                        bytes,
                        state,
                        gpuva,
                        mapping: None,
                    }),
                )?;
                put64(memory, out, resource)?;
                Ok(S_OK)
            }
            "CreateRootSignature" => {
                // (nodeMask, blob, length, riid, out)
                let blob = arg(args, memory, 2)?;
                let length = arg(args, memory, 3)?;
                let out = arg(args, memory, 5)?;
                put64(memory, out, 0)?;
                if blob == 0 || length == 0 || length > 64 * 1024 {
                    return Err(E_INVALIDARG);
                }
                let mut bytes = vec![0u8; length as usize];
                memory.read_bytes(blob, &mut bytes).map_err(|_| E_POINTER)?;
                let signature = crate::root_signature_codec::RootSignature::decode_rts0(&bytes)
                    .map_err(|_| E_INVALIDARG)?;
                signature.validate().map_err(|_| E_INVALIDARG)?;
                let root = self.create(memory, Iface::RootSig, Kind::RootSig(signature))?;
                put64(memory, out, root)?;
                Ok(S_OK)
            }
            "CreateComputePipelineState" => {
                // (desc, riid, out) — desc: root sig u64, shader ptr u64,
                // shader len u64 at documented offsets of the desc struct.
                let desc = arg(args, memory, 1)?;
                let out = arg(args, memory, 3)?;
                put64(memory, out, 0)?;
                if desc == 0 {
                    return Err(E_POINTER);
                }
                let root = memory.read_u64(desc).map_err(|_| E_POINTER)?;
                self.kind(root, |kind| match kind {
                    Kind::RootSig(sig) => Some(sig),
                    _ => None,
                })?;
                let shader_ptr = memory.read_u64(desc + 8).map_err(|_| E_POINTER)?;
                let shader_len = memory.read_u64(desc + 16).map_err(|_| E_POINTER)?;
                if shader_ptr == 0 || shader_len == 0 || shader_len > 1024 * 1024 {
                    return Err(E_INVALIDARG);
                }
                let mut shader = vec![0u8; shader_len as usize];
                memory
                    .read_bytes(shader_ptr, &mut shader)
                    .map_err(|_| E_POINTER)?;
                // Compile eagerly so malformed bytecode fails here, as the
                // documentation requires, rather than at dispatch. A bounded
                // SM6 compute module is admitted alongside the original SM5
                // DXBC profile; the two executable formats remain disjoint.
                let compute_dxil = match xenora_dxil::parse_dxbc(&shader) {
                    Ok(module) if module.stage == xenora_dxil::dxil::Stage::Compute => Some(module),
                    Ok(_) => return Err(E_INVALIDARG),
                    Err(_) => {
                        xenora_dxbc::container::Container::parse(&shader)
                            .and_then(|c| c.shader())
                            .map_err(|_| E_INVALIDARG)?;
                        None
                    }
                };
                let pso = self.create(
                    memory,
                    Iface::Pso,
                    Kind::Pso(Box::new(Pso {
                        compute: true,
                        root,
                        shader,
                        compute_dxil,
                        vs: Vec::new(),
                        ps: Vec::new(),
                        input_elements: Vec::new(),
                        num_rts: 0,
                        rtv_format: 0,
                        cull_mode: 0,
                        front_ccw: false,
                        write_mask: 0,
                        mesh_pipeline: None,
                    })),
                )?;
                put64(memory, out, pso)?;
                Ok(S_OK)
            }
            "CreateGraphicsPipelineState" => {
                // (desc, riid, out) — field offsets follow the documented
                // x64 layout of D3D12_GRAPHICS_PIPELINE_STATE_DESC and are
                // pinned by static assertions in the witness fixture.
                let desc = arg(args, memory, 1)?;
                let out = arg(args, memory, 3)?;
                put64(memory, out, 0)?;
                if desc == 0 {
                    return Err(E_POINTER);
                }
                let root = memory.read_u64(desc).map_err(|_| E_POINTER)?;
                self.kind(root, |kind| match kind {
                    Kind::RootSig(sig) => Some(sig),
                    _ => None,
                })?;
                let read_shader = |offset: u64| -> Result<Vec<u8>, u64> {
                    let ptr = memory.read_u64(desc + offset).map_err(|_| E_POINTER)?;
                    let len = memory.read_u64(desc + offset + 8).map_err(|_| E_POINTER)?;
                    if ptr == 0 || len == 0 || len > 1024 * 1024 {
                        return Err(E_INVALIDARG);
                    }
                    let mut bytes = vec![0u8; len as usize];
                    memory.read_bytes(ptr, &mut bytes).map_err(|_| E_POINTER)?;
                    Ok(bytes)
                };
                let vs = read_shader(8)?;
                let ps = read_shader(24)?;
                let parse_stage = |bytes: &[u8],
                                   stage: xenora_dxbc::decode::ShaderStage|
                 -> Result<
                    Vec<xenora_dxbc::container::SignatureParameter>,
                    u64,
                > {
                    let container = xenora_dxbc::container::Container::parse(bytes)
                        .map_err(|_| E_INVALIDARG)?;
                    let shader = container.shader().map_err(|_| E_INVALIDARG)?;
                    if shader.stage != stage {
                        return Err(E_INVALIDARG);
                    }
                    xenora_dxbc::interp::validate_graphics_stage(&shader).map_err(|_| E_NOTIMPL)?;
                    container.input_signature().map_err(|_| E_INVALIDARG)
                };
                let vs_inputs = parse_stage(&vs, xenora_dxbc::decode::ShaderStage::Vertex)?;
                parse_stage(&ps, xenora_dxbc::decode::ShaderStage::Pixel)?;
                // Input layout: pointer at desc+552, count at desc+560; each
                // element is 32 bytes at the documented x64 layout.
                let layout_ptr = memory.read_u64(desc + 552).map_err(|_| E_POINTER)?;
                let layout_count = memory.read_u32(desc + 560).map_err(|_| E_POINTER)?;
                if layout_count > 32 || (layout_count > 0 && layout_ptr == 0) {
                    return Err(E_INVALIDARG);
                }
                let mut elements = Vec::new();
                for n in 0..layout_count as u64 {
                    let base = layout_ptr + n * 32;
                    let name_ptr = memory.read_u64(base).map_err(|_| E_POINTER)?;
                    if name_ptr == 0 {
                        return Err(E_INVALIDARG);
                    }
                    let mut semantic = String::new();
                    for byte in 0..64u64 {
                        let c = memory.read_u8(name_ptr + byte).map_err(|_| E_POINTER)?;
                        if c == 0 {
                            break;
                        }
                        semantic.push(c as char);
                    }
                    elements.push(InputElement {
                        semantic,
                        semantic_index: memory.read_u32(base + 8).map_err(|_| E_POINTER)?,
                        format: memory.read_u32(base + 12).map_err(|_| E_POINTER)?,
                        slot: memory.read_u32(base + 16).map_err(|_| E_POINTER)?,
                        offset: memory.read_u32(base + 20).map_err(|_| E_POINTER)?,
                    });
                }
                // Every vertex-shader input must be fed by exactly one
                // element; the documented mismatch diagnostic is creation
                // failure, not a draw-time surprise.
                for input in &vs_inputs {
                    if input.system_value != 0 {
                        continue;
                    }
                    if !elements.iter().any(|e| {
                        e.semantic_index == input.semantic_index
                            && e.semantic.eq_ignore_ascii_case(&input.name)
                    }) {
                        return Err(E_INVALIDARG);
                    }
                }
                let num_rts = memory.read_u32(desc + 576).map_err(|_| E_POINTER)?;
                if num_rts == 0 || num_rts > 1 {
                    return Err(E_NOTIMPL);
                }
                let rtv_format = memory.read_u32(desc + 580).map_err(|_| E_POINTER)?;
                if !matches!(rtv_format, 28 | 87) {
                    return Err(E_NOTIMPL);
                }
                let topology_type = memory.read_u32(desc + 572).map_err(|_| E_POINTER)?;
                if topology_type != 3 {
                    // Triangle lists only in this bounded slice.
                    return Err(E_NOTIMPL);
                }
                let cull_mode = memory.read_u32(desc + 456).map_err(|_| E_POINTER)?;
                let front_ccw = memory.read_u32(desc + 460).map_err(|_| E_POINTER)? != 0;
                let write_mask = memory.read_u8(desc + 164).map_err(|_| E_POINTER)?;
                if memory.read_u32(desc + 496).map_err(|_| E_POINTER)? != 0 {
                    // DepthEnable: depth rasterization is outside this slice.
                    return Err(E_NOTIMPL);
                }
                let pso = self.create(
                    memory,
                    Iface::Pso,
                    Kind::Pso(Box::new(Pso {
                        compute: false,
                        root,
                        shader: Vec::new(),
                        compute_dxil: None,
                        vs,
                        ps,
                        input_elements: elements,
                        num_rts,
                        rtv_format,
                        cull_mode,
                        front_ccw,
                        write_mask,
                        mesh_pipeline: None,
                    })),
                )?;
                put64(memory, out, pso)?;
                Ok(S_OK)
            }
            "CreatePipelineState" => {
                // (streamDesc, riid, out). This bounded first stream profile
                // admits object/mesh/fragment DXIL pipelines whose only root
                // signature is empty and whose render target is one RGBA8 view.
                let desc = arg(args, memory, 1)?;
                let iid = arg(args, memory, 2)?;
                let out = arg(args, memory, 3)?;
                put64(memory, out, 0)?;
                let id = read_guid(memory, iid)?;
                const IID_IUNKNOWN: [u8; 16] =
                    [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
                if id != IID_PSO && id != IID_IUNKNOWN {
                    return Err(E_NOINTERFACE);
                }
                let stream = pipeline_stream::parse_pipeline_stream(memory, desc)?;
                let root_address = stream.root_signature.ok_or(E_INVALIDARG)?;
                let root_signature = self
                    .kind(root_address, |kind| match kind {
                        Kind::RootSig(signature) => Some(signature),
                        _ => None,
                    })?
                    .clone();
                let read_shader =
                    |bytecode: pipeline_stream::ShaderBytecode| -> Result<Vec<u8>, u64> {
                        let mut bytes = vec![0u8; bytecode.length as usize];
                        memory
                            .read_bytes(bytecode.pointer, &mut bytes)
                            .map_err(|_| E_POINTER)?;
                        Ok(bytes)
                    };
                if let Some(compute_shader) = stream.cs {
                    let compute_only = pipeline_stream::PipelineStream {
                        root_signature: stream.root_signature,
                        cs: stream.cs,
                        ..Default::default()
                    };
                    if stream != compute_only {
                        return Err(E_NOTIMPL);
                    }
                    let shader = read_shader(compute_shader)?;
                    let compute_dxil = match xenora_dxil::parse_dxbc(&shader) {
                        Ok(module) if module.stage == xenora_dxil::dxil::Stage::Compute => {
                            Some(module)
                        }
                        Ok(_) => return Err(E_INVALIDARG),
                        Err(_) => {
                            xenora_dxbc::container::Container::parse(&shader)
                                .and_then(|c| c.shader())
                                .map_err(|_| E_INVALIDARG)?;
                            None
                        }
                    };
                    let pso = self.create(
                        memory,
                        Iface::Pso,
                        Kind::Pso(Box::new(Pso {
                            compute: true,
                            root: root_address,
                            shader,
                            compute_dxil,
                            vs: Vec::new(),
                            ps: Vec::new(),
                            input_elements: Vec::new(),
                            num_rts: 0,
                            rtv_format: 0,
                            cull_mode: 1,
                            front_ccw: false,
                            write_mask: 0x0f,
                            mesh_pipeline: None,
                        })),
                    )?;
                    put64(memory, out, pso)?;
                    return Ok(S_OK);
                }
                if !root_signature.parameters.is_empty() {
                    return Err(E_NOTIMPL);
                }
                if stream.vs.is_some() || stream.cs.is_some() {
                    return Err(E_NOTIMPL);
                }
                let (Some(mesh_shader), Some(pixel_shader)) = (stream.mesh, stream.ps) else {
                    return Err(E_NOTIMPL);
                };
                if let Some(rasterizer) = stream.rasterizer
                    && (rasterizer.conservative != 0 || rasterizer.cull_mode != 1)
                {
                    return Err(E_NOTIMPL);
                }
                if let Some(depth) = stream.depth_stencil
                    && (depth.depth_enable || depth.stencil_enable)
                {
                    return Err(E_NOTIMPL);
                }
                if stream.input_layout_elements.is_some_and(|count| count != 0)
                    || stream.strip_cut_value.is_some_and(|value| value != 0)
                    || stream.primitive_topology.is_some_and(|value| value != 3)
                    || stream.depth_stencil_format.is_some_and(|value| value != 0)
                {
                    return Err(E_NOTIMPL);
                }
                let Some((rt_count, rt_formats)) = stream.render_target_formats else {
                    return Err(E_INVALIDARG);
                };
                if rt_count != 1 || rt_formats[0] != 28 {
                    return Err(E_NOTIMPL);
                }
                let parse_stage = |bytes: &[u8],
                                   stage: xenora_dxil::dxil::Stage|
                 -> Result<xenora_dxil::dxil::Module, u64> {
                    let module = xenora_dxil::parse_dxbc(bytes).map_err(|_| E_INVALIDARG)?;
                    if module.stage != stage {
                        return Err(E_INVALIDARG);
                    }
                    Ok(module)
                };
                let mesh = parse_stage(&read_shader(mesh_shader)?, xenora_dxil::dxil::Stage::Mesh)?;
                let pixel =
                    parse_stage(&read_shader(pixel_shader)?, xenora_dxil::dxil::Stage::Pixel)?;
                if mesh.mesh.as_ref().is_none_or(|state| {
                    state.topology != xenora_dxil::dxil::MeshOutputTopology::Triangle
                }) {
                    return Err(E_NOTIMPL);
                }
                let amplification = if let Some(bytecode) = stream.amplification {
                    let module = parse_stage(
                        &read_shader(bytecode)?,
                        xenora_dxil::dxil::Stage::Amplification,
                    )?;
                    let object_bytes = module
                        .amplification
                        .as_ref()
                        .ok_or(E_INVALIDARG)?
                        .payload_bytes;
                    let mesh_bytes = mesh.mesh.as_ref().ok_or(E_INVALIDARG)?.payload_bytes;
                    if object_bytes != mesh_bytes {
                        return Err(E_INVALIDARG);
                    }
                    Some(module)
                } else {
                    if mesh.mesh.as_ref().ok_or(E_INVALIDARG)?.payload_bytes != 0 {
                        return Err(E_INVALIDARG);
                    }
                    None
                };
                let pso = self.create(
                    memory,
                    Iface::Pso,
                    Kind::Pso(Box::new(Pso {
                        compute: false,
                        root: root_address,
                        shader: Vec::new(),
                        compute_dxil: None,
                        vs: Vec::new(),
                        ps: Vec::new(),
                        input_elements: Vec::new(),
                        num_rts: 1,
                        rtv_format: 28,
                        cull_mode: 1,
                        front_ccw: false,
                        write_mask: 0x0f,
                        mesh_pipeline: Some(MeshPipeline {
                            amplification,
                            mesh,
                            pixel,
                        }),
                    })),
                )?;
                put64(memory, out, pso)?;
                Ok(S_OK)
            }
            "GetRaytracingAccelerationStructurePrebuildInfo" => {
                self.raytracing_prebuild_info(memory, arg(args, memory, 1)?, arg(args, memory, 2)?)
            }
            "CheckDriverMatchingIdentifier" => {
                let serialized_type = arg(args, memory, 1)? as u32;
                let address = arg(args, memory, 2)?;
                if serialized_type != 0 {
                    return Ok(1); // UNSUPPORTED_TYPE
                }
                if address == 0 {
                    return Err(E_POINTER);
                }
                let mut identifier = [0u8; 32];
                memory
                    .read_bytes(address, &mut identifier)
                    .map_err(|_| E_POINTER)?;
                Ok(raytracing::driver_matching_identifier(&identifier))
            }
            "CreateCommandSignature" => {
                // (desc, rootSignature, riid, out). The x64 descriptor layouts
                // and argument-ordering constraints are parsed in the isolated
                // indirect module; unsupported types fail explicitly.
                let desc = arg(args, memory, 1)?;
                let root = arg(args, memory, 2)?;
                let iid = arg(args, memory, 3)?;
                let out = arg(args, memory, 4)?;
                put64(memory, out, 0)?;
                let id = read_guid(memory, iid)?;
                const IID_IUNKNOWN: [u8; 16] =
                    [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
                if id != IID_COMMAND_SIGNATURE && id != IID_IUNKNOWN {
                    return Err(E_NOINTERFACE);
                }
                let root_signature = if root == 0 {
                    None
                } else {
                    Some(self.kind(root, |kind| match kind {
                        Kind::RootSig(signature) => Some(signature),
                        _ => None,
                    })?)
                };
                let signature = indirect::parse_command_signature(memory, desc, root_signature)?;
                let object = self.create(
                    memory,
                    Iface::CommandSignature,
                    Kind::CommandSignature(signature),
                )?;
                put64(memory, out, object)?;
                Ok(S_OK)
            }
            "CreateDescriptorHeap" => {
                // (desc, riid, out) — desc: type u32, count u32, flags u32.
                let desc = arg(args, memory, 1)?;
                let out = arg(args, memory, 3)?;
                put64(memory, out, 0)?;
                if desc == 0 {
                    return Err(E_POINTER);
                }
                let heap_type = memory.read_u32(desc).map_err(|_| E_POINTER)?;
                let count = memory.read_u32(desc + 4).map_err(|_| E_POINTER)?;
                let flags = memory.read_u32(desc + 8).map_err(|_| E_POINTER)?;
                if heap_type > 3 || count == 0 || count > 1024 * 16 {
                    return Err(E_INVALIDARG);
                }
                let _increment = match heap_type {
                    HEAP_CBV_SRV_UAV => 32,
                    HEAP_SAMPLER => 16,
                    _ => 8,
                };
                let heap = self.create(
                    memory,
                    Iface::Heap,
                    Kind::Heap(DescHeap {
                        heap_type,
                        count,
                        shader_visible: flags & 1 != 0,
                        entries: BTreeMap::new(),
                    }),
                )?;
                put64(memory, out, heap)?;
                Ok(S_OK)
            }
            "CreateShaderResourceView" => {
                // (resource, desc, destHandle) — void method; invalid input
                // must fail the guest loudly rather than silently.
                let resource = arg(args, memory, 1)?;
                let dest = arg(args, memory, 3)?;
                self.view_write(memory, resource, 0, dest, arg(args, memory, 2)?)?;
                Ok(S_OK)
            }
            "CreateUnorderedAccessView" => {
                let resource = arg(args, memory, 1)?;
                let dest = arg(args, memory, 4)?;
                self.view_write(memory, resource, 2, dest, arg(args, memory, 2)?)?;
                Ok(S_OK)
            }
            "CreateConstantBufferView" => {
                let resource_guess = arg(args, memory, 1)?; // desc
                let dest = arg(args, memory, 2)?;
                // Desc: BufferLocation u64, SizeInBytes u32.
                if resource_guess == 0 {
                    return Err(E_POINTER);
                }
                let location = memory.read_u64(resource_guess).map_err(|_| E_POINTER)?;
                let size = memory.read_u32(resource_guess + 8).map_err(|_| E_POINTER)?;
                if size == 0 || !size.is_multiple_of(256) {
                    return Err(E_INVALIDARG);
                }
                let resource = self.resource_by_gpuva(location)?;
                self.view_write(memory, resource, 1, dest, 0)?;
                Ok(S_OK)
            }
            "CreateRenderTargetView" => {
                // (resource, desc, destHandle) — the view targets RTV heaps;
                // a null desc admits the documented default first-mip view.
                let resource = arg(args, memory, 1)?;
                let dest = arg(args, memory, 3)?;
                {
                    let r = self.kind(resource, |k| match k {
                        Kind::Resource(r) => Some(r),
                        _ => None,
                    })?;
                    if r.dimension_buffer || !matches!(r.format, 28 | 87) {
                        return Err(E_INVALIDARG);
                    }
                }
                let heap_address = dest & !0xffff;
                let index = Self::view_index(HEAP_RTV, dest);
                match self.live_mut(heap_address).map(|object| &mut object.kind) {
                    Some(Kind::Heap(heap)) if heap.heap_type == HEAP_RTV && index < heap.count => {
                        heap.entries.insert(
                            index,
                            View {
                                resource,
                                kind: 3,
                                format: 0,
                            },
                        );
                        Ok(S_OK)
                    }
                    _ => Err(E_INVALIDARG),
                }
            }
            "CreateDepthStencilView" | "CopyDescriptors" | "CopyDescriptorsSimple" => Ok(S_OK),
            "CreateSampler" => {
                // (desc, destHandle) — bounded normalized nearest/clamp sampler.
                let desc = arg(args, memory, 1)?;
                let dest = arg(args, memory, 2)?;
                if desc == 0 {
                    return Err(E_POINTER);
                }
                let filter = memory.read_u32(desc).map_err(|_| E_POINTER)?;
                let address_u = memory.read_u32(desc + 4).map_err(|_| E_POINTER)?;
                let address_v = memory.read_u32(desc + 8).map_err(|_| E_POINTER)?;
                let address_w = memory.read_u32(desc + 12).map_err(|_| E_POINTER)?;
                if filter != 0 || address_u != 3 || address_v != 3 || address_w != 3 {
                    return Err(E_NOTIMPL);
                }
                let heap_address = dest & !0xffff;
                let index = ((dest & 0xffff) / 16) as u32;
                match self.live_mut(heap_address).map(|object| &mut object.kind) {
                    Some(Kind::Heap(heap))
                        if heap.heap_type == HEAP_SAMPLER && index < heap.count =>
                    {
                        heap.entries.insert(
                            index,
                            View {
                                resource: u64::MAX,
                                kind: 4,
                                format: 0,
                            },
                        );
                        Ok(S_OK)
                    }
                    _ => Err(E_INVALIDARG),
                }
            }
            "GetCopyableFootprints" => {
                // (desc, first, count, base, layouts*, rows*, rowSize*, total*)
                let desc = arg(args, memory, 1)?;
                let count = arg(args, memory, 3)? as usize;
                let layouts = arg(args, memory, 5)?;
                let rows_out = arg(args, memory, 6)?;
                let total_out = arg(args, memory, 8)?;
                if desc == 0 || count == 0 || count > 32 {
                    return Err(E_INVALIDARG);
                }
                let width = memory.read_u64(desc + 8).map_err(|_| E_POINTER)?;
                let height = memory.read_u32(desc + 16).map_err(|_| E_POINTER)?;
                let format = memory.read_u32(desc + 24).map_err(|_| E_POINTER)?;
                let bpp = 4u64;
                let _ = format;
                let row_pitch = (width * bpp + 255) & !255;
                let size = row_pitch * height.max(1) as u64;
                let mut total = 0u64;
                for index in 0..count {
                    let offset = (total + 511) & !511;
                    if layouts != 0 {
                        memory
                            .write_u64(layouts + index as u64 * 32, offset)
                            .map_err(|_| E_POINTER)?;
                        memory
                            .write_u32(layouts + index as u64 * 32 + 8, format)
                            .map_err(|_| E_POINTER)?;
                        memory
                            .write_u32(layouts + index as u64 * 32 + 12, width as u32)
                            .map_err(|_| E_POINTER)?;
                        memory
                            .write_u32(layouts + index as u64 * 32 + 16, height)
                            .map_err(|_| E_POINTER)?;
                        memory
                            .write_u32(layouts + index as u64 * 32 + 20, 1)
                            .map_err(|_| E_POINTER)?;
                        memory
                            .write_u32(layouts + index as u64 * 32 + 24, row_pitch as u32)
                            .map_err(|_| E_POINTER)?;
                    }
                    if rows_out != 0 {
                        memory
                            .write_u32(rows_out + index as u64 * 4, height)
                            .map_err(|_| E_POINTER)?;
                    }
                    total = offset + size;
                }
                if total_out != 0 {
                    memory.write_u64(total_out, total).map_err(|_| E_POINTER)?;
                }
                Ok(S_OK)
            }
            "GetResourceAllocationInfo" | "CheckFeatureSupport" => Ok(S_OK),
            _ => Err(E_NOTIMPL),
        }
    }

    fn increment(&self, heap_type: u32) -> u64 {
        match heap_type {
            HEAP_CBV_SRV_UAV => 32,
            HEAP_SAMPLER => 16,
            HEAP_RTV => 8,
            HEAP_DSV => 8,
            _ => 0,
        }
    }

    fn device_mut(&mut self) -> Result<&mut Device, u64> {
        self.objects
            .values_mut()
            .find_map(|object| match &mut object.kind {
                Kind::Device(device) => Some(device),
                _ => None,
            })
            .ok_or(E_FAIL)
    }

    fn resource_by_gpuva(&self, gpuva: u64) -> Result<u64, u64> {
        self.objects
            .iter()
            .find_map(|(address, object)| match &object.kind {
                Kind::Resource(resource)
                    if gpuva >= resource.gpuva
                        && gpuva < resource.gpuva + resource.bytes.len() as u64 =>
                {
                    Some(*address)
                }
                _ => None,
            })
            .ok_or(E_INVALIDARG)
    }

    fn view_write(
        &mut self,
        _memory: &mut GuestMemory,
        resource: u64,
        kind: u32,
        dest: u64,
        desc: u64,
    ) -> Result<(), u64> {
        let _ = self.kind(resource, |k| match k {
            Kind::Resource(r) => Some(r),
            _ => None,
        })?;
        // Descriptor handles encode heap object address + byte offset.
        let heap_address = dest & !0xffff;
        let index = ((dest & 0xffff) / 32) as u32;
        // The bounded texture-SRV profile admits RGBA8 Texture2D views. Other
        // view metadata remains a documented no-op for raw/structured buffers.
        let resource_format = self
            .kind(resource, |k| match k {
                Kind::Resource(r) => Some(&r.format),
                _ => None,
            })?
            .to_owned();
        let format = if kind == 0 && desc != 0 {
            let view_format = _memory.read_u32(desc).map_err(|_| E_POINTER)?;
            let dimension = _memory.read_u32(desc + 4).map_err(|_| E_POINTER)?;
            if dimension != 4 || view_format != 28 {
                return Err(E_NOTIMPL);
            }
            view_format
        } else {
            resource_format
        };
        match self.live_mut(heap_address).map(|object| &mut object.kind) {
            Some(Kind::Heap(heap)) if heap.heap_type == HEAP_CBV_SRV_UAV && index < heap.count => {
                heap.entries.insert(
                    index,
                    View {
                        resource,
                        kind,
                        format,
                    },
                );
                Ok(())
            }
            _ => Err(E_INVALIDARG),
        }
    }

    fn resource_invoke(
        &mut self,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
        this: u64,
    ) -> Result<u64, u64> {
        match method {
            "GetGPUVirtualAddress" => Ok(self
                .kind(this, |kind| match kind {
                    Kind::Resource(r) => Some(r),
                    _ => None,
                })?
                .gpuva),
            "Map" => {
                // (subresource, readRange, out)
                let out = arg(args, memory, 3)?;
                put64(memory, out, 0)?;
                let heap_type = self
                    .kind(this, |kind| match kind {
                        Kind::Resource(r) => Some(r),
                        _ => None,
                    })?
                    .heap_type;
                if heap_type == HEAP_DEFAULT {
                    return Err(E_INVALIDARG);
                }
                // Reflect the resource bytes into freshly mapped guest memory
                // for the lifetime of the map.
                let size = self
                    .kind(this, |kind| match kind {
                        Kind::Resource(r) => Some(r),
                        _ => None,
                    })?
                    .bytes
                    .len();
                let heap = memory.create_private_heap(0).ok_or(E_OUTOFMEMORY)?;
                let guest = memory
                    .map_heap_allocation(heap, size.max(1))
                    .map_err(|_| E_OUTOFMEMORY)?;
                let snapshot = self
                    .kind(this, |kind| match kind {
                        Kind::Resource(r) => Some(r),
                        _ => None,
                    })?
                    .bytes
                    .clone();
                memory.write_bytes(guest, &snapshot).map_err(|_| {
                    memory.release_heap_allocation(heap, guest);
                    E_OUTOFMEMORY
                })?;
                if let Kind::Resource(resource) = &mut self.live_mut(this).ok_or(E_INVALIDARG)?.kind
                {
                    resource.mapping = Some((heap, guest));
                }
                put64(memory, out, guest)?;
                Ok(S_OK)
            }
            "Unmap" => {
                let mapping = self
                    .kind(this, |kind| match kind {
                        Kind::Resource(r) => Some(r),
                        _ => None,
                    })?
                    .mapping;
                if let Some((heap, guest)) = mapping {
                    let size = self
                        .kind(this, |kind| match kind {
                            Kind::Resource(r) => Some(r),
                            _ => None,
                        })?
                        .bytes
                        .len();
                    let mut bytes = vec![0u8; size];
                    memory
                        .read_bytes(guest, &mut bytes)
                        .map_err(|_| E_POINTER)?;
                    if let Kind::Resource(resource) =
                        &mut self.live_mut(this).ok_or(E_INVALIDARG)?.kind
                    {
                        resource.bytes = bytes;
                        resource.mapping = None;
                    }
                    memory.release_heap_allocation(heap, guest);
                }
                Ok(S_OK)
            }
            "GetDesc" => {
                // sret ABI, verified against the clang windows-msvc caller:
                // the hidden return pointer occupies RCX and `this` shifts
                // to RDX, so the object is argument 1 and the destination
                // is argument 0. Documented in docs/runtime/d3d12-dxbc.md.
                let ret = arg(args, memory, 0)?;
                let real_this = arg(args, memory, 1)?;
                let (dimension, width, height, format) = {
                    let r = self.kind(real_this, |kind| match kind {
                        Kind::Resource(r) => Some(r),
                        _ => None,
                    })?;
                    (
                        if r.dimension_buffer { 0u32 } else { 2u32 },
                        r.width,
                        r.height,
                        r.format,
                    )
                };
                if ret == 0 {
                    return Err(E_POINTER);
                }
                memory.write_u32(ret, dimension).map_err(|_| E_POINTER)?;
                memory.write_u64(ret + 8, width).map_err(|_| E_POINTER)?;
                memory.write_u32(ret + 16, height).map_err(|_| E_POINTER)?;
                memory.write_u32(ret + 24, format).map_err(|_| E_POINTER)?;
                Ok(ret)
            }
            _ => Ok(S_OK),
        }
    }

    /// Whether `address` currently identifies any live object owned by this
    /// COM registry, irrespective of interface kind.
    pub(crate) fn has_live_object(&self, address: u64) -> bool {
        self.live(address).is_some()
    }

    /// Whether `address` is exactly a live COM `ID3D12Fence` object.
    pub(crate) fn is_live_fence(&self, address: u64) -> bool {
        self.live(address)
            .is_some_and(|object| matches!(object.kind, Kind::Fence(_)))
    }

    /// Whether `address` is exactly a live COM `ID3D12Device` object.
    pub(crate) fn is_live_device(&self, address: u64) -> bool {
        self.live(address)
            .is_some_and(|object| matches!(object.kind, Kind::Device(_)))
    }

    /// Validate that `address` is a live COM `ID3D12Resource` buffer and
    /// copy bytes into its exact bounded range.
    pub(crate) fn write_resource_buffer(
        &mut self,
        address: u64,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), u64> {
        let object = self.live_mut(address).ok_or(E_INVALIDARG)?;
        let Kind::Resource(resource) = &mut object.kind else {
            return Err(E_INVALIDARG);
        };
        if !resource.dimension_buffer {
            return Err(E_INVALIDARG);
        }
        let end = offset.checked_add(bytes.len() as u64).ok_or(E_INVALIDARG)?;
        if end > resource.bytes.len() as u64 || bytes.is_empty() {
            return Err(E_INVALIDARG);
        }
        resource.bytes[offset as usize..end as usize].copy_from_slice(bytes);
        Ok(())
    }

    pub(crate) fn validate_resource_buffer_write(
        &self,
        address: u64,
        offset: u64,
        size: usize,
    ) -> Result<(), u64> {
        let resource = self.kind(address, |kind| match kind {
            Kind::Resource(resource) if resource.dimension_buffer => Some(resource),
            _ => None,
        })?;
        let end = offset.checked_add(size as u64).ok_or(E_INVALIDARG)?;
        if size == 0 || end > resource.bytes.len() as u64 {
            return Err(E_INVALIDARG);
        }
        Ok(())
    }

    fn texture_layout(resource: &Resource) -> Result<Vec<(usize, u32, u32, usize)>, u64> {
        if resource.dimension_buffer {
            return Err(E_INVALIDARG);
        }
        let array_count = u32::from(resource.depth_or_array_size.max(1));
        let mip_count = u32::from(resource.mip_levels.max(1));
        let mut layout = Vec::with_capacity((array_count * mip_count) as usize);
        let mut offset = 0usize;
        for _array in 0..array_count {
            for mip in 0..mip_count {
                let width = resource.width.checked_shr(mip).unwrap_or(0).max(1);
                let height = resource.height.checked_shr(mip).unwrap_or(0).max(1);
                if width > u64::from(u32::MAX) || u64::from(height) > u64::from(u32::MAX) {
                    return Err(E_INVALIDARG);
                }
                let width = width as u32;
                let bytes = usize::try_from(width)
                    .ok()
                    .and_then(|w| usize::try_from(height).ok().map(|h| w * h * 4))
                    .ok_or(E_INVALIDARG)?;
                layout.push((offset, width, height, bytes));
                offset = offset.checked_add(bytes).ok_or(E_INVALIDARG)?;
            }
        }
        if offset > resource.bytes.len() {
            return Err(E_INVALIDARG);
        }
        Ok(layout)
    }

    pub(crate) fn texture_region_byte_count(
        &self,
        address: u64,
        subresource: u32,
        region: [u32; 6],
    ) -> Result<usize, u64> {
        let resource = self.kind(address, |kind| match kind {
            Kind::Resource(resource) if !resource.dimension_buffer => Some(resource),
            _ => None,
        })?;
        let layout = Self::texture_layout(resource)?;
        let (_, width, height, _) = layout
            .get(subresource as usize)
            .copied()
            .ok_or(E_INVALIDARG)?;
        let [left, top, front, right, bottom, back] = region;
        if left >= right || top >= bottom || front >= back || back != 1 {
            return Err(E_INVALIDARG);
        }
        if right > width || bottom > height {
            return Err(E_INVALIDARG);
        }
        let row = usize::try_from(right - left)
            .ok()
            .and_then(|v| v.checked_mul(4))
            .ok_or(E_INVALIDARG)?;
        row.checked_mul((bottom - top) as usize)
            .and_then(|v| v.checked_mul((back - front) as usize))
            .ok_or(E_INVALIDARG)
    }

    pub(crate) fn write_texture_region(
        &mut self,
        address: u64,
        subresource: u32,
        region: [u32; 6],
        bytes: &[u8],
    ) -> Result<(), u64> {
        if self.texture_region_byte_count(address, subresource, region)? != bytes.len() {
            return Err(E_INVALIDARG);
        }
        let object = self.live_mut(address).ok_or(E_INVALIDARG)?;
        let Kind::Resource(resource) = &mut object.kind else {
            return Err(E_INVALIDARG);
        };
        let layout = Self::texture_layout(resource)?;
        let (base, width, _height, _) = layout[subresource as usize];
        let [left, top, front, right, bottom, back] = region;
        let row_bytes = (right - left) as usize * 4;
        let mut source = 0usize;
        for _z in front..back {
            for y in top..bottom {
                let start = base + (y as usize * width as usize + left as usize) * 4;
                let end = start + row_bytes;
                resource.bytes[start..end].copy_from_slice(&bytes[source..source + row_bytes]);
                source += row_bytes;
            }
        }
        Ok(())
    }

    pub(crate) fn texture_subresources_byte_count(
        &self,
        address: u64,
        first_subresource: u32,
    ) -> Result<usize, u64> {
        let resource = self.kind(address, |kind| match kind {
            Kind::Resource(resource) if !resource.dimension_buffer => Some(resource),
            _ => None,
        })?;
        let layout = Self::texture_layout(resource)?;
        if first_subresource as usize >= layout.len() {
            return Err(E_INVALIDARG);
        }
        layout[first_subresource as usize..]
            .iter()
            .try_fold(0usize, |sum, entry| sum.checked_add(entry.3))
            .ok_or(E_INVALIDARG)
    }

    pub(crate) fn write_texture_subresources(
        &mut self,
        address: u64,
        first_subresource: u32,
        bytes: &[u8],
    ) -> Result<(), u64> {
        if self.texture_subresources_byte_count(address, first_subresource)? != bytes.len() {
            return Err(E_INVALIDARG);
        }
        let object = self.live_mut(address).ok_or(E_INVALIDARG)?;
        let Kind::Resource(resource) = &mut object.kind else {
            return Err(E_INVALIDARG);
        };
        let layout = Self::texture_layout(resource)?;
        let mut source = 0usize;
        for (offset, _, _, size) in &layout[first_subresource as usize..] {
            let end = source + size;
            resource.bytes[*offset..*offset + size].copy_from_slice(&bytes[source..end]);
            source = end;
        }
        Ok(())
    }

    /// Signal a live COM `ID3D12Fence` and fire every completion event whose
    /// threshold is now met. Foreign, released or wrong-type pointers fail.
    pub(crate) fn signal_fence_object(
        &mut self,
        state: &ServicesState,
        address: u64,
        value: u64,
    ) -> Result<(), u64> {
        self.kind(address, |kind| match kind {
            Kind::Fence(fence) => Some(fence),
            _ => None,
        })?;
        self.fence_update(state, address, value);
        Ok(())
    }

    fn fence_invoke(
        &mut self,
        state: &Arc<ServicesState>,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
        this: u64,
    ) -> Result<u64, u64> {
        match method {
            "GetCompletedValue" => Ok(self
                .kind(this, |kind| match kind {
                    Kind::Fence(f) => Some(f),
                    _ => None,
                })?
                .value),
            "Signal" => {
                let value = arg(args, memory, 1)?;
                self.fence_update(state, this, value);
                Ok(S_OK)
            }
            "SetEventOnCompletion" => {
                let value = arg(args, memory, 1)?;
                let event = arg(args, memory, 2)?;
                if event == 0 {
                    return Err(E_INVALIDARG);
                }
                let current = self
                    .kind(this, |kind| match kind {
                        Kind::Fence(f) => Some(f),
                        _ => None,
                    })?
                    .value;
                if current >= value {
                    super::events::set_event(state, event);
                } else if let Kind::Fence(fence) =
                    &mut self.live_mut(this).ok_or(E_INVALIDARG)?.kind
                {
                    fence.waits.push((value, event));
                }
                Ok(S_OK)
            }
            _ => Err(E_NOTIMPL),
        }
    }

    /// Advance a fence and fire every event whose threshold is now met.
    fn fence_update(&mut self, state: &ServicesState, this: u64, value: u64) {
        let mut fire = Vec::new();
        if let Some(object) = self.live_mut(this)
            && let Kind::Fence(fence) = &mut object.kind
        {
            fence.value = fence.value.max(value);
            let completed = fence.value;
            fence.waits.retain(|(threshold, event)| {
                if completed >= *threshold {
                    fire.push(*event);
                    false
                } else {
                    true
                }
            });
        }
        for event in fire {
            super::events::set_event(state, event);
        }
    }

    fn queue_invoke(
        &mut self,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
        this: u64,
    ) -> Result<u64, u64> {
        match method {
            "Signal" => {
                let fence = arg(args, memory, 1)?;
                let value = arg(args, memory, 2)?;
                self.kind(fence, |kind| match kind {
                    Kind::Fence(f) => Some(f),
                    _ => None,
                })?;
                // The queue executes synchronously; the fence completes at once.
                let state_ptr = SERVICES_STATE.with(|cell| cell.borrow().clone());
                if let Some(state) = state_ptr {
                    self.fence_update(&state, fence, value);
                } else if let Some(object) = self.live_mut(fence)
                    && let Kind::Fence(f) = &mut object.kind
                {
                    f.value = f.value.max(value);
                }
                Ok(S_OK)
            }
            "Wait" => {
                let fence = arg(args, memory, 1)?;
                let value = arg(args, memory, 2)?;
                let completed = self
                    .kind(fence, |kind| match kind {
                        Kind::Fence(f) => Some(f),
                        _ => None,
                    })?
                    .value;
                if completed < value {
                    return Err(E_FAIL);
                }
                Ok(S_OK)
            }
            "ExecuteCommandLists" => {
                let count = arg(args, memory, 1)? as usize;
                let array = arg(args, memory, 2)?;
                if count == 0 || count > 64 || array == 0 {
                    return Err(E_INVALIDARG);
                }
                let _ = this;
                let mut lists = Vec::new();
                for index in 0..count {
                    let list = memory
                        .read_u64(array + index as u64 * 8)
                        .map_err(|_| E_POINTER)?;
                    lists.push(self.canonical(list));
                }
                for list in lists {
                    self.execute_list(list, memory)?;
                    // The allocator is reusable once execution completes.
                    let allocator = self
                        .kind(list, |kind| match kind {
                            Kind::CmdList(c) => Some(c),
                            _ => None,
                        })
                        .map(|list| list.allocator);
                    if let Ok(allocator) = allocator
                        && let Some(object) = self.live_mut(allocator)
                        && let Kind::Allocator(alloc) = &mut object.kind
                    {
                        alloc.pending = false;
                        alloc.in_use = false;
                    }
                }
                Ok(S_OK)
            }
            "GetDesc" => Ok(S_OK),
            _ => Ok(S_OK),
        }
    }

    /// Execute one closed command list against resource state, validating
    /// barriers before any mutation takes place.
    fn execute_list(&mut self, address: u64, memory: &mut GuestMemory) -> Result<(), u64> {
        let commands = {
            let list = self
                .kind(address, |kind| match kind {
                    Kind::CmdList(c) => Some(c),
                    _ => None,
                })
                .map_err(|_| E_INVALIDARG)?;
            if !list.closed {
                return Err(E_FAIL);
            }
            list.commands.clone()
        };
        let mut pso: Option<u64> = self
            .kind(address, |kind| match kind {
                Kind::CmdList(c) => Some(c),
                _ => None,
            })
            .ok()
            .and_then(|list| list.pso);
        let mut constants: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut tables: BTreeMap<u32, u64> = BTreeMap::new();
        let mut direct_cbv: BTreeMap<u32, u64> = BTreeMap::new();
        let mut direct_srv: BTreeMap<u32, u64> = BTreeMap::new();
        let mut direct_uav: BTreeMap<u32, u64> = BTreeMap::new();
        let mut graphics_constants: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        let mut vertex_buffers: BTreeMap<u32, (u64, u32, u32)> = BTreeMap::new();
        let mut index_buffer: Option<(u64, u32, u32)> = None;
        let mut topology: u32 = 0;
        let mut viewport: Option<[f32; 6]> = None;
        let mut render_targets: Vec<u64> = Vec::new();
        let mut descriptor_heaps: Vec<u64> = Vec::new();
        for command in commands {
            match command {
                Command::Barrier(transitions) => {
                    for (resource, before, after) in transitions {
                        let current = self
                            .kind(resource, |kind| match kind {
                                Kind::Resource(r) => Some(r),
                                _ => None,
                            })
                            .map_err(|_| E_INVALIDARG)?
                            .state;
                        // Promotion/demotion: a mismatching before-state is a
                        // documented diagnostic; fail rather than corrupt.
                        if current != before && !(current & before) != 0 {
                            return Err(E_FAIL);
                        }
                        if let Kind::Resource(r) =
                            &mut self.live_mut(resource).ok_or(E_INVALIDARG)?.kind
                        {
                            r.state = after;
                        }
                    }
                }
                Command::CopyBuffer {
                    dst,
                    dst_offset,
                    src,
                    src_offset,
                    size,
                } => {
                    self.copy_bytes(dst, dst_offset, src, src_offset, size)?;
                }
                Command::CopyResource { dst, src } => {
                    let size = self
                        .kind(src, |kind| match kind {
                            Kind::Resource(r) => Some(r),
                            _ => None,
                        })?
                        .bytes
                        .len() as u64;
                    self.copy_bytes(dst, 0, src, 0, size)?;
                }
                Command::SetPipeline(p) => pso = Some(p),
                Command::SetComputeRoot(_root) => {}
                Command::DescriptorHeaps(heaps) => descriptor_heaps = heaps,
                Command::SetConstant {
                    index,
                    value,
                    offset,
                } => {
                    let entry = constants.entry(index).or_default();
                    let slot = offset as usize;
                    if entry.len() <= slot {
                        entry.resize(slot + 1, 0);
                    }
                    entry[slot] = value;
                }
                Command::SetConstants {
                    index,
                    values,
                    offset,
                } => {
                    let entry = constants.entry(index).or_default();
                    let slot = offset as usize;
                    if entry.len() < slot + values.len() {
                        entry.resize(slot + values.len(), 0);
                    }
                    entry[slot..slot + values.len()].copy_from_slice(&values);
                }
                Command::SetTable { index, handle } => {
                    tables.insert(index, handle);
                }
                Command::SetDirect { kind, index, gpuva } => match kind {
                    1 => {
                        direct_cbv.insert(index, gpuva);
                    }
                    2 => {
                        direct_srv.insert(index, gpuva);
                    }
                    _ => {
                        direct_uav.insert(index, gpuva);
                    }
                },
                Command::Dispatch { x, y, z } => {
                    self.execute_dispatch(
                        pso.ok_or(E_FAIL)?,
                        [x, y, z],
                        &constants,
                        &tables,
                        &direct_cbv,
                        &direct_srv,
                        &direct_uav,
                        address,
                    )?;
                }
                Command::DispatchMesh { x, y, z } => {
                    self.execute_mesh(
                        pso.ok_or(E_FAIL)?,
                        [x, y, z],
                        &render_targets,
                        &descriptor_heaps,
                    )?;
                }
                Command::SetGraphicsConstants {
                    index,
                    values,
                    offset,
                } => {
                    let entry = graphics_constants.entry(index).or_default();
                    let slot = offset as usize;
                    if entry.len() < slot + values.len() {
                        entry.resize(slot + values.len(), 0);
                    }
                    entry[slot..slot + values.len()].copy_from_slice(&values);
                }
                Command::VertexBuffers { start_slot, views } => {
                    for (n, view) in views.iter().enumerate() {
                        vertex_buffers.insert(start_slot + n as u32, *view);
                    }
                }
                Command::IndexBuffer(view) => index_buffer = view,
                Command::Topology(value) => topology = value,
                Command::Viewports(values) => viewport = values.first().copied(),
                Command::RenderTargets { handles } => render_targets = handles,
                Command::ClearRenderTarget { handle, color } => {
                    self.execute_clear_rt(handle, color)?;
                }
                Command::Draw { vertices, start } => {
                    self.execute_draw(
                        pso.ok_or(E_FAIL)?,
                        vertices,
                        start,
                        &graphics_constants,
                        &vertex_buffers,
                        topology,
                        viewport.ok_or(E_FAIL)?,
                        &render_targets,
                        None,
                    )?;
                }
                Command::DrawIndexed {
                    indices,
                    start_index,
                    base_vertex,
                } => {
                    self.execute_indexed_draw(
                        pso.ok_or(E_FAIL)?,
                        indices,
                        start_index,
                        base_vertex,
                        &graphics_constants,
                        &vertex_buffers,
                        index_buffer.ok_or(E_FAIL)?,
                        topology,
                        viewport.ok_or(E_FAIL)?,
                        &render_targets,
                    )?;
                }
                Command::ExecuteIndirect {
                    signature,
                    max_commands,
                    argument_buffer,
                    argument_offset,
                    count_buffer,
                    count_offset,
                } => {
                    self.execute_indirect(
                        signature,
                        max_commands,
                        argument_buffer,
                        argument_offset,
                        count_buffer,
                        count_offset,
                        pso.ok_or(E_FAIL)?,
                        &mut constants,
                        &mut tables,
                        &mut direct_cbv,
                        &mut direct_srv,
                        &mut direct_uav,
                        &mut graphics_constants,
                        &mut vertex_buffers,
                        &mut index_buffer,
                        topology,
                        viewport,
                        &render_targets,
                        &descriptor_heaps,
                        address,
                    )?;
                }
                Command::BuildAccelerationStructure { desc } => {
                    self.execute_build_acceleration_structure(memory, desc)?;
                }
                Command::EmitAccelerationStructurePostbuildInfo {
                    desc,
                    count,
                    sources,
                } => {
                    self.execute_acceleration_postbuild_info(memory, desc, count, sources)?;
                }
                Command::CopyAccelerationStructure { dst, src, mode } => {
                    self.execute_copy_acceleration_structure(dst, src, mode)?;
                }
                Command::CopyTexture {
                    dst_resource,
                    dst_buffer,
                    footprint,
                    src_resource,
                    src_buffer,
                    src_footprint,
                } => {
                    self.execute_copy_texture(
                        dst_resource,
                        dst_buffer,
                        footprint,
                        src_resource,
                        src_buffer,
                        src_footprint,
                    )?;
                }
            }
        }
        Ok(())
    }

    /// Resolve a descriptor handle to its view, validating heap and type.
    /// Decode a synthetic CPU/GPU descriptor handle. The low 16 bits carry
    /// the byte offset from the heap start, so the descriptor index depends
    /// on the heap-type stride exactly as `increment` advertises it: RTV and
    /// DSV descriptors are 8 bytes, samplers 16 and CBV/SRV/UAV 32.
    fn view_index(heap_type: u32, handle: u64) -> u32 {
        let stride = match heap_type {
            HEAP_CBV_SRV_UAV => 32,
            HEAP_SAMPLER => 16,
            _ => 8,
        };
        ((handle & 0xffff) / stride) as u32
    }

    fn view_at(&self, handle: u64) -> Result<(u64, u32), u64> {
        let heap_address = handle & !0xffff;
        let heap = self.kind(heap_address, |k| match k {
            Kind::Heap(h) => Some(h),
            _ => None,
        })?;
        let index = Self::view_index(heap.heap_type, handle);
        heap.entries
            .get(&index)
            .map(|view| (view.resource, view.kind))
            .ok_or(E_INVALIDARG)
    }

    fn execute_clear_rt(&mut self, handle: u64, color: [f32; 4]) -> Result<(), u64> {
        let (resource, _kind) = self.view_at(handle)?;
        let r = self.kind(resource, |k| match k {
            Kind::Resource(r) => Some(r),
            _ => None,
        })?;
        if r.state != STATE_RENDER_TARGET {
            return Err(E_FAIL);
        }
        if r.dimension_buffer || r.width == 0 || r.height == 0 {
            return Err(E_INVALIDARG);
        }
        let pixel: [u8; 4] = std::array::from_fn(|n| (color[n].clamp(0.0, 1.0) * 255.0) as u8);
        let swizzled = if r.format == 87 {
            [pixel[2], pixel[1], pixel[0], pixel[3]]
        } else {
            pixel
        };
        let count = r.width as usize * r.height as usize;
        let bytes = swizzled.repeat(count);
        let r = self.kind(resource, |k| match k {
            Kind::Resource(r) => Some(r),
            _ => None,
        })?;
        if r.bytes.len() != bytes.len() {
            return Err(E_INVALIDARG);
        }
        if let Kind::Resource(r) = &mut self.live_mut(resource).ok_or(E_INVALIDARG)?.kind {
            r.bytes = bytes;
        }
        Ok(())
    }

    fn resource_range_bytes(&self, gpuva: u64, size: u64) -> Result<(u64, u64, Vec<u8>), u64> {
        let address = self.resource_by_gpuva(gpuva)?;
        let resource = self.kind(address, |kind| match kind {
            Kind::Resource(resource) => Some(resource),
            _ => None,
        })?;
        let offset = gpuva - resource.gpuva;
        let end = offset.checked_add(size).ok_or(E_INVALIDARG)?;
        if end > resource.bytes.len() as u64 {
            return Err(E_INVALIDARG);
        }
        Ok((
            address,
            offset,
            resource.bytes[offset as usize..end as usize].to_vec(),
        ))
    }

    fn write_resource_range(&mut self, gpuva: u64, bytes: &[u8]) -> Result<(), u64> {
        let address = self.resource_by_gpuva(gpuva)?;
        let (base, length) = {
            let resource = self.kind(address, |kind| match kind {
                Kind::Resource(resource) => Some(resource),
                _ => None,
            })?;
            (resource.gpuva, resource.bytes.len() as u64)
        };
        let offset = gpuva - base;
        let end = offset.checked_add(bytes.len() as u64).ok_or(E_INVALIDARG)?;
        if end > length {
            return Err(E_INVALIDARG);
        }
        if let Kind::Resource(resource) = &mut self.live_mut(address).ok_or(E_INVALIDARG)?.kind {
            resource.bytes[offset as usize..end as usize].copy_from_slice(bytes);
        }
        Ok(())
    }

    fn create_reference_blas(
        &mut self,
        dest: u64,
        triangles: &[[[f32; 3]; 3]],
        opaque: bool,
    ) -> Result<(), u64> {
        use xenora_ref::raytracing::{Backend, TriangleGeometry, TriangleIndices};
        if triangles.is_empty() {
            return Err(E_INVALIDARG);
        }
        let mut vertices = Vec::with_capacity(triangles.len() * 36);
        for triangle in triangles {
            for point in triangle {
                for value in point {
                    vertices.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
        let indices = (0..triangles.len() as u32 * 3).collect::<Vec<_>>();
        let geometry = TriangleGeometry {
            vertices: &vertices,
            vertex_count: triangles.len() * 3,
            vertex_stride: 12,
            indices: TriangleIndices::U32(&indices),
            opaque,
        };
        let handle = self
            .software_raytracing
            .lock()
            .expect("software raytracing backend")
            .create_blas(&geometry)
            .map_err(|_| E_FAIL)?;
        self.software_blas.insert(dest, handle);
        Ok(())
    }

    fn update_reference_blas(
        &mut self,
        dest: u64,
        triangles: &[[[f32; 3]; 3]],
        opaque: bool,
    ) -> Result<(), u64> {
        use xenora_ref::raytracing::{TriangleGeometry, TriangleIndices};
        let Some(handle) = self.software_blas.get(&dest).copied() else {
            return self.create_reference_blas(dest, triangles, opaque);
        };
        if triangles.is_empty() {
            return Err(E_INVALIDARG);
        }
        let mut vertices = Vec::with_capacity(triangles.len() * 36);
        for triangle in triangles {
            for point in triangle {
                for value in point {
                    vertices.extend_from_slice(&value.to_le_bytes());
                }
            }
        }
        let indices = (0..triangles.len() as u32 * 3).collect::<Vec<_>>();
        let geometry = TriangleGeometry {
            vertices: &vertices,
            vertex_count: triangles.len() * 3,
            vertex_stride: 12,
            indices: TriangleIndices::U32(&indices),
            opaque,
        };
        self.software_raytracing
            .lock()
            .expect("software raytracing backend")
            .update_blas(handle, &geometry)
            .map_err(|_| E_FAIL)
    }

    fn reference_tlas_inputs(
        &self,
        instances: &[raytracing::Instance],
    ) -> Result<Option<ReferenceTlasInputs>, u64> {
        use xenora_ref::raytracing::{Instance, InstanceOptions};
        let mut structures = Vec::new();
        let mut structure_indices = BTreeMap::new();
        let mut converted = Vec::with_capacity(instances.len());
        for instance in instances {
            let index = if let Some(index) = structure_indices.get(&instance.blas) {
                *index
            } else {
                let Some(handle) = self.software_blas.get(&instance.blas).copied() else {
                    // The source does not currently name a live software BLAS.
                    return Ok(None);
                };
                let index = structures.len() as u32;
                structures.push(handle);
                structure_indices.insert(instance.blas, index);
                index
            };
            converted.push(Instance {
                transform: instance.transform,
                structure_index: index,
                mask: u8::try_from(instance.mask).map_err(|_| E_INVALIDARG)?,
                // Bottom-level opacity controls candidates in this bounded
                // profile; instance override flags are not yet modelled.
                options: InstanceOptions {
                    opaque: false,
                    disable_triangle_culling: false,
                },
            });
        }
        Ok(Some((structures, converted)))
    }

    fn create_reference_tlas(
        &mut self,
        dest: u64,
        instances: &[raytracing::Instance],
    ) -> Result<(), u64> {
        use xenora_ref::raytracing::Backend;
        let Some((structures, converted)) = self.reference_tlas_inputs(instances)? else {
            return Ok(());
        };
        let handle = self
            .software_raytracing
            .lock()
            .expect("software raytracing backend")
            .create_tlas(&structures, &converted)
            .map_err(|_| E_FAIL)?;
        self.software_tlas.insert(dest, handle);
        Ok(())
    }

    fn update_reference_tlas(
        &mut self,
        dest: u64,
        instances: &[raytracing::Instance],
    ) -> Result<(), u64> {
        use xenora_ref::raytracing::Backend;
        let Some(handle) = self.software_tlas.get(&dest).copied() else {
            return self.create_reference_tlas(dest, instances);
        };
        let Some((structures, converted)) = self.reference_tlas_inputs(instances)? else {
            self.software_tlas.remove(&dest);
            return Ok(());
        };
        self.software_raytracing
            .lock()
            .expect("software raytracing backend")
            .update_tlas(handle, &structures, &converted)
            .map_err(|_| E_FAIL)
    }

    fn execute_build_acceleration_structure(
        &mut self,
        memory: &mut GuestMemory,
        desc: u64,
    ) -> Result<(), u64> {
        if desc == 0 {
            return Err(E_POINTER);
        }
        let dest = memory.read_u64(desc).map_err(|_| E_POINTER)?;
        let inputs = raytracing::read_inputs(memory, desc + 8)?;
        let source = memory.read_u64(desc + 32).map_err(|_| E_POINTER)?;
        let scratch = memory.read_u64(desc + 40).map_err(|_| E_POINTER)?;
        let perform_update = inputs.flags & 0x20 != 0;
        let _source_snapshot = if perform_update {
            if source == 0 {
                return Err(E_INVALIDARG);
            }
            let source_snapshot = self
                .acceleration_structures
                .get(&source)
                .cloned()
                .ok_or(E_INVALIDARG)?;
            if source_snapshot.ty != inputs.ty
                || !source_snapshot.allow_update
                || source_snapshot.input_count != inputs.count
            {
                return Err(E_INVALIDARG);
            }
            if inputs.ty == 0 && source_snapshot.elements != u64::from(inputs.count) {
                return Err(E_INVALIDARG);
            }
            Some(source_snapshot)
        } else {
            if source != 0 {
                return Err(E_INVALIDARG);
            }
            None
        };
        let mut triangles = Vec::new();
        let mut instances = Vec::new();
        let mut geometries = Vec::new();
        let mut reference_opaque = true;
        let elements = if inputs.ty == 0 {
            let bytes_len = u64::from(inputs.count) * raytracing::INSTANCE_DESC_BYTES;
            let (_, _, instance_bytes) = self.resource_range_bytes(inputs.descs, bytes_len)?;
            for index in 0..inputs.count as usize {
                let start = index * raytracing::INSTANCE_DESC_BYTES as usize;
                let instance = raytracing::decode_instance(
                    &instance_bytes[start..start + raytracing::INSTANCE_DESC_BYTES as usize],
                )?;
                if !self.acceleration_structures.contains_key(&instance.blas) {
                    return Err(E_INVALIDARG);
                }
                instances.push(instance);
            }
            u64::from(inputs.count)
        } else {
            for index in 0..inputs.count {
                let geometry_address = raytracing::geometry_address(memory, inputs, index)?;
                let geometry = raytracing::read_geometry(memory, geometry_address)?;
                reference_opaque &= geometry.flags & 1 != 0;
                if geometry.ty != 0 {
                    return Err(E_NOTIMPL);
                }
                if geometry.vertex_format != 6
                    || geometry.vertex_count == 0
                    || geometry.vertex_stride < 12
                {
                    return Err(E_INVALIDARG);
                }
                let vertex_len = u64::from(geometry.vertex_count)
                    .checked_mul(geometry.vertex_stride)
                    .ok_or(E_INVALIDARG)?;
                let (_, _, vertex_bytes) =
                    self.resource_range_bytes(geometry.vertex_buffer, vertex_len)?;
                let transform = if geometry.transform3x4 != 0 {
                    let (_, _, bytes) = self.resource_range_bytes(geometry.transform3x4, 48)?;
                    Some(raytracing::decode_transform(&bytes)?)
                } else {
                    None
                };
                let indices = if geometry.index_count != 0 {
                    if geometry.index_count % 3 != 0 || !matches!(geometry.index_format, 42 | 57) {
                        return Err(E_INVALIDARG);
                    }
                    let index_size = if geometry.index_format == 42 { 4 } else { 2 };
                    let index_len = u64::from(geometry.index_count) * index_size;
                    let (_, _, bytes) =
                        self.resource_range_bytes(geometry.index_buffer, index_len)?;
                    let mut decoded = Vec::with_capacity(geometry.index_count as usize);
                    for n in 0..geometry.index_count as usize {
                        let start = n * index_size as usize;
                        decoded.push(if index_size == 4 {
                            u32::from_le_bytes(bytes[start..start + 4].try_into().expect("u32"))
                        } else {
                            u32::from(u16::from_le_bytes(
                                bytes[start..start + 2].try_into().expect("u16"),
                            ))
                        });
                    }
                    decoded
                } else {
                    if geometry.index_format != 0 || geometry.vertex_count % 3 != 0 {
                        return Err(E_INVALIDARG);
                    }
                    (0..geometry.vertex_count).collect::<Vec<u32>>()
                };
                geometries.push(GeometryState {
                    flags: geometry.flags,
                    transform_present: geometry.transform3x4 != 0,
                    index_format: geometry.index_format,
                    vertex_format: geometry.vertex_format,
                    index_count: geometry.index_count,
                    vertex_count: geometry.vertex_count,
                    vertex_stride: geometry.vertex_stride,
                    indices: indices.clone(),
                });
                for triangle in indices.as_chunks::<3>().0 {
                    if triangle.iter().any(|index| *index >= geometry.vertex_count) {
                        return Err(E_INVALIDARG);
                    }
                    let mut points = [[0.0; 3]; 3];
                    for (point_index, index) in triangle.iter().enumerate() {
                        let relative = (*index as usize)
                            .checked_mul(geometry.vertex_stride as usize)
                            .ok_or(E_INVALIDARG)?;
                        let mut point = raytracing::f32_triplet(&vertex_bytes, relative)?;
                        if let Some(transform) = transform {
                            point = raytracing::apply_transform(point, &transform);
                        }
                        points[point_index] = point;
                    }
                    triangles.push(points);
                }
            }
            triangles.len() as u64
        };
        if perform_update
            && inputs.ty == 1
            && let Some(source_snapshot) = &_source_snapshot
            && (elements != source_snapshot.elements
                || source_snapshot.opaque != reference_opaque
                || source_snapshot.geometries != geometries)
        {
            return Err(E_INVALIDARG);
        }
        let (result_size, scratch_size, _) =
            raytracing::prebuild_sizes(elements, inputs.flags & 1 != 0);
        let (_, _, _) = self.resource_range_bytes(dest, result_size)?;
        let (_, _, _) = self.resource_range_bytes(scratch, scratch_size)?;
        self.write_resource_range(dest, &raytracing::write_header(inputs.ty, elements, false))?;
        self.acceleration_structures.insert(
            dest,
            AccelerationStructure {
                ty: inputs.ty,
                elements,
                triangles: triangles.clone(),
                instances: instances.clone(),
                compacted: false,
                allow_update: inputs.flags & 1 != 0,
                input_count: inputs.count,
                opaque: reference_opaque,
                geometries,
            },
        );
        if inputs.ty == 1 {
            if perform_update && dest == source {
                self.update_reference_blas(dest, &triangles, reference_opaque)?;
            } else {
                self.create_reference_blas(dest, &triangles, reference_opaque)?;
            }
        } else if perform_update && dest == source {
            self.update_reference_tlas(dest, &instances)?;
        } else {
            self.create_reference_tlas(dest, &instances)?;
        }
        Ok(())
    }

    fn execute_copy_acceleration_structure(
        &mut self,
        dest: u64,
        src: u64,
        mode: u32,
    ) -> Result<(), u64> {
        if dest == src {
            return Err(E_INVALIDARG);
        }
        if mode == 4 {
            let (_, _, header) =
                self.resource_range_bytes(src, raytracing::SERIALIZED_HEADER_BYTES as u64)?;
            let (serialized_size, _, _) = raytracing::serialized_header(&header)?;
            let (_, _, serialized) = self.resource_range_bytes(src, serialized_size)?;
            let (structure, deserialized_size) = raytracing::deserialize(&serialized)?;
            let (_, _, _) = self.resource_range_bytes(dest, deserialized_size)?;
            if structure.ty == 0
                && structure
                    .instances
                    .iter()
                    .any(|instance| !self.software_blas.contains_key(&instance.blas))
            {
                // This bounded implementation materializes its CPU-reference TLAS
                // immediately, so referenced BLAS locations must already contain
                // compatible opaque BLAS data. Hardware permits later population;
                // that ordering remains outside this profile.
                return Err(E_INVALIDARG);
            }
            self.write_resource_range(
                dest,
                &raytracing::write_header(structure.ty, structure.elements, structure.compacted),
            )?;
            let ty = structure.ty;
            let triangles = structure.triangles.clone();
            let instances = structure.instances.clone();
            if ty == 1 {
                self.create_reference_blas(dest, &triangles, structure.opaque)?;
            } else {
                self.create_reference_tlas(dest, &instances)?;
            }
            self.acceleration_structures.insert(dest, structure);
            return Ok(());
        }
        if mode == 2 || mode > 4 {
            return Err(E_NOTIMPL);
        }
        let source = self
            .acceleration_structures
            .get(&src)
            .cloned()
            .ok_or(E_INVALIDARG)?;
        if mode == 3 {
            let (bytes, _, _) = raytracing::serialize(&source)?;
            self.write_resource_range(dest, &bytes)?;
            return Ok(());
        }
        let stored_elements = if source.ty == 0 {
            source.instances.len() as u64
        } else {
            source.triangles.len() as u64
        };
        if stored_elements != source.elements {
            return Err(E_FAIL);
        }
        let required = if mode == 0 {
            raytracing::prebuild_sizes(source.elements, false).0
        } else {
            raytracing::compacted_size(source.elements)
        };
        let (_, _, _) = self.resource_range_bytes(dest, required)?;
        self.write_resource_range(
            dest,
            &raytracing::write_header(source.ty, source.elements, mode == 1),
        )?;
        let source_type = source.ty;
        let mut copied = source;
        copied.compacted = mode == 1;
        self.acceleration_structures.insert(dest, copied);
        if source_type == 0 {
            if let Some(handle) = self.software_tlas.get(&src).copied() {
                self.software_tlas.insert(dest, handle);
            }
        } else if let Some(handle) = self.software_blas.get(&src).copied() {
            self.software_blas.insert(dest, handle);
        }
        Ok(())
    }

    fn execute_acceleration_postbuild_info(
        &mut self,
        memory: &mut GuestMemory,
        desc: u64,
        count: u32,
        sources: u64,
    ) -> Result<(), u64> {
        if desc == 0 || sources == 0 {
            return Err(E_POINTER);
        }
        let dest = memory.read_u64(desc).map_err(|_| E_POINTER)?;
        let info_type = memory.read_u32(desc + 8).map_err(|_| E_POINTER)?;
        if !matches!(info_type, 0 | 2 | 3) {
            return Err(E_NOTIMPL);
        }
        for index in 0..count {
            let source = memory
                .read_u64(sources + u64::from(index) * 8)
                .map_err(|_| E_POINTER)?;
            let structure = self
                .acceleration_structures
                .get(&source)
                .ok_or(E_INVALIDARG)?;
            if info_type == 2 {
                let (serialized, _, pointer_count) = raytracing::serialize(structure)?;
                let serialized_size = serialized.len() as u64;
                let mut output = [0u8; 16];
                output[..8].copy_from_slice(&serialized_size.to_le_bytes());
                output[8..].copy_from_slice(&pointer_count.to_le_bytes());
                self.write_resource_range(dest + u64::from(index) * 16, &output)?;
            } else {
                let value = if info_type == 0 || structure.compacted {
                    raytracing::compacted_size(structure.elements)
                } else {
                    raytracing::prebuild_sizes(structure.elements, false).0
                };
                self.write_resource_range(dest + u64::from(index) * 8, &value.to_le_bytes())?;
            }
        }
        Ok(())
    }

    fn native_mesh_heap_resources(&self, descriptor_heaps: &[u64]) -> Option<MeshHeapResources> {
        if descriptor_heaps.is_empty() {
            return None;
        }
        let mut textures = None;
        let mut sampler_count = None;
        for heap_address in descriptor_heaps {
            let heap = self
                .kind(*heap_address, |kind| match kind {
                    Kind::Heap(heap) => Some(heap),
                    _ => None,
                })
                .ok()?;
            if !heap.shader_visible || heap.count == 0 {
                return None;
            }
            match heap.heap_type {
                HEAP_CBV_SRV_UAV if textures.is_none() => {
                    if !(1..=64).contains(&heap.count) {
                        return None;
                    }
                    let mut values = Vec::with_capacity(heap.count as usize);
                    for index in 0..heap.count {
                        let view = heap.entries.get(&index)?;
                        if view.kind != 0 || view.format != 28 {
                            return None;
                        }
                        let resource = self
                            .kind(view.resource, |kind| match kind {
                                Kind::Resource(resource) => Some(resource),
                                _ => None,
                            })
                            .ok()?;
                        if resource.dimension_buffer
                            || resource.format != 28
                            || resource.width == 0
                            || resource.width > usize::MAX as u64
                            || resource.bytes.len() as u64
                                != resource.width * u64::from(resource.height) * 4
                        {
                            return None;
                        }
                        values.push((
                            resource.width as usize,
                            resource.height as usize,
                            resource.bytes.clone(),
                        ));
                    }
                    textures = Some(values);
                }
                HEAP_SAMPLER if sampler_count.is_none() => {
                    if !(1..=16).contains(&heap.count)
                        || !(0..heap.count).all(|index| {
                            heap.entries.get(&index).is_some_and(|view| view.kind == 4)
                        })
                    {
                        return None;
                    }
                    sampler_count = Some(heap.count as usize);
                }
                _ => return None,
            }
        }
        Some(MeshHeapResources {
            textures: textures?,
            sampler_count: sampler_count?,
        })
    }

    fn execute_mesh(
        &mut self,
        pso: u64,
        groups: [u32; 3],
        render_targets: &[u64],
        descriptor_heaps: &[u64],
    ) -> Result<(), u64> {
        let pipeline = {
            let pso = self.kind(pso, |kind| match kind {
                Kind::Pso(p) => Some(p),
                _ => None,
            })?;
            pso.mesh_pipeline.clone().ok_or(E_INVALIDARG)?
        };
        if render_targets.len() != 1 {
            return Err(E_NOTIMPL);
        }
        let (resource, view_kind) = self.view_at(render_targets[0])?;
        if view_kind != 3 {
            return Err(E_INVALIDARG);
        }
        let (width, height, mut image) = {
            let resource = self.kind(resource, |kind| match kind {
                Kind::Resource(resource) => Some(resource),
                _ => None,
            })?;
            if resource.state != STATE_RENDER_TARGET
                || resource.dimension_buffer
                || resource.format != 28
                || resource.width == 0
                || resource.height == 0
                || resource.width > u64::from(u32::MAX)
                || resource.bytes.len() as u64 != resource.width * u64::from(resource.height) * 4
            {
                return Err(E_INVALIDARG);
            }
            (
                resource.width as usize,
                resource.height as usize,
                resource.bytes.clone(),
            )
        };
        // Execution classification is decided before any execution and
        // recorded exactly once output commits. CPU execution is never
        // reported as native GPU execution. The bounded native mesh profile
        // requires an amplification stage because the native Metal object
        // pipeline is an object/mesh pair; mesh-only pipelines execute
        // through the deterministic CPU reference with classified evidence
        // rather than failing or reporting false native execution.
        let mut reference_fallback = false;
        if let Some(backend) = self.mesh_backend.clone() {
            let heap_resources = self.native_mesh_heap_resources(descriptor_heaps);
            let admissible = pipeline.amplification.is_some()
                && (descriptor_heaps.is_empty() || heap_resources.is_some());
            if admissible {
                let rendered = backend
                    .render_mesh(
                        &pipeline,
                        groups,
                        width,
                        height,
                        &image,
                        heap_resources.as_ref(),
                    )
                    .map_err(|_| E_FAIL)?;
                if rendered.len() != image.len() {
                    return Err(E_FAIL);
                }
                if let Kind::Resource(resource) =
                    &mut self.live_mut(resource).ok_or(E_INVALIDARG)?.kind
                {
                    resource.bytes.copy_from_slice(&rendered);
                }
                self.evidence.mesh_native += 1;
                return Ok(());
            }
            reference_fallback = true;
        }
        let mut bindings = xenora_dxil::interp::Bindings::default();
        let mut resource_heap_bound = false;
        let mut sampler_heap_bound = false;
        for heap_address in descriptor_heaps {
            let heap = self.kind(*heap_address, |kind| match kind {
                Kind::Heap(heap) => Some(heap),
                _ => None,
            })?;
            if !heap.shader_visible {
                return Err(E_INVALIDARG);
            }
            match heap.heap_type {
                HEAP_CBV_SRV_UAV if !resource_heap_bound => {
                    resource_heap_bound = true;
                    bindings.resource_heap = vec![
                        xenora_dxil::interp::HeapResource::Buffer {
                            data: Vec::new(),
                            writable: false,
                        };
                        heap.count as usize
                    ];
                    for (&index, view) in &heap.entries {
                        if index >= heap.count {
                            return Err(E_INVALIDARG);
                        }
                        let resource = self.kind(view.resource, |kind| match kind {
                            Kind::Resource(resource) => Some(resource),
                            _ => None,
                        })?;
                        let value = match view.kind {
                            0 if !resource.dimension_buffer && view.format == 28 => {
                                xenora_dxil::interp::HeapResource::Texture(
                                    xenora_dxil::interp::Texture2D {
                                        width: resource.width as u32,
                                        height: resource.height,
                                        rgba8: resource.bytes.clone(),
                                    },
                                )
                            }
                            0 => xenora_dxil::interp::HeapResource::Buffer {
                                data: resource
                                    .bytes
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .map(|chunk| u32::from_le_bytes(*chunk))
                                    .collect(),
                                writable: false,
                            },
                            1 => xenora_dxil::interp::HeapResource::CBuffer(
                                resource
                                    .bytes
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .map(|chunk| u32::from_le_bytes(*chunk))
                                    .collect(),
                            ),
                            2 => xenora_dxil::interp::HeapResource::Buffer {
                                data: resource
                                    .bytes
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .map(|chunk| u32::from_le_bytes(*chunk))
                                    .collect(),
                                writable: true,
                            },
                            _ => return Err(E_INVALIDARG),
                        };
                        bindings.resource_heap[index as usize] = value;
                    }
                }
                HEAP_SAMPLER if !sampler_heap_bound => {
                    sampler_heap_bound = true;
                    bindings.sampler_heap =
                        vec![xenora_dxil::interp::SamplerDescriptor; heap.count as usize];
                }
                HEAP_CBV_SRV_UAV | HEAP_SAMPLER => return Err(E_INVALIDARG),
                _ => {}
            }
        }
        let meshlets = if let Some(amplification) = &pipeline.amplification {
            xenora_dxil::interp::run_mesh_pipeline(
                amplification,
                &pipeline.mesh,
                &mut bindings,
                groups,
                32,
            )
            .map_err(|_| E_FAIL)?
        } else {
            let mut meshlets = Vec::new();
            for z in 0..groups[2] {
                for y in 0..groups[1] {
                    for x in 0..groups[0] {
                        meshlets.push(
                            xenora_dxil::interp::run_mesh_group(
                                &pipeline.mesh,
                                &mut bindings,
                                [x, y, z],
                                &[],
                                32,
                            )
                            .map_err(|_| E_FAIL)?,
                        );
                    }
                }
            }
            if groups.contains(&0) {
                return Err(E_INVALIDARG);
            }
            meshlets
        };
        xenora_dxil::interp::render_meshlets_over(
            &pipeline.mesh,
            &pipeline.pixel,
            &mut bindings,
            &meshlets,
            [width, height],
            &mut image,
        )
        .map_err(|_| E_FAIL)?;
        if let Kind::Resource(resource) = &mut self.live_mut(resource).ok_or(E_INVALIDARG)?.kind {
            resource.bytes.copy_from_slice(&image);
        }
        if reference_fallback {
            self.evidence.mesh_reference_fallback += 1;
        } else {
            self.evidence.mesh_reference += 1;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_indexed_draw(
        &mut self,
        pso: u64,
        indices: u32,
        start_index: u32,
        base_vertex: i32,
        graphics_constants: &BTreeMap<u32, Vec<u32>>,
        vertex_buffers: &BTreeMap<u32, (u64, u32, u32)>,
        index_buffer: (u64, u32, u32),
        topology: u32,
        viewport: [f32; 6],
        render_targets: &[u64],
    ) -> Result<(), u64> {
        if indices == 0 {
            return Ok(());
        }
        let (gpuva, size, format) = index_buffer;
        let width = match format {
            42 => 4u64,
            57 => 2,
            _ => return Err(E_INVALIDARG),
        };
        if size == 0 || !u64::from(size).is_multiple_of(width) {
            return Err(E_INVALIDARG);
        }
        let resource = self.resource_by_gpuva(gpuva)?;
        let bytes = {
            let resource = self.kind(resource, |kind| match kind {
                Kind::Resource(resource) => Some(resource),
                _ => None,
            })?;
            let base = gpuva - resource.gpuva;
            let end = base.checked_add(u64::from(size)).ok_or(E_INVALIDARG)?;
            if end > resource.bytes.len() as u64 {
                return Err(E_INVALIDARG);
            }
            resource.bytes[base as usize..end as usize].to_vec()
        };
        let mut decoded = Vec::with_capacity(size as usize / width as usize);
        for chunk in bytes.chunks(width as usize) {
            decoded.push(if width == 4 {
                u32::from_le_bytes(chunk.try_into().expect("u32 index"))
            } else {
                u32::from(u16::from_le_bytes(chunk.try_into().expect("u16 index")))
            });
        }
        self.execute_draw(
            pso,
            indices,
            0,
            graphics_constants,
            vertex_buffers,
            topology,
            viewport,
            render_targets,
            Some((&decoded, start_index, base_vertex)),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_draw(
        &mut self,
        pso: u64,
        vertices: u32,
        start: u32,
        graphics_constants: &BTreeMap<u32, Vec<u32>>,
        vertex_buffers: &BTreeMap<u32, (u64, u32, u32)>,
        topology: u32,
        viewport: [f32; 6],
        render_targets: &[u64],
        indexed: Option<(&[u32], u32, i32)>,
    ) -> Result<(), u64> {
        use xenora_dxbc::interp::{
            AlphaBlend, BlendState, CullMode, RasterInputs, RasterState, SamplerState, render_bound,
        };
        if vertices == 0 {
            return Ok(());
        }
        if vertices > 1023 || !vertices.is_multiple_of(3) || topology != 4 {
            return Err(E_NOTIMPL);
        }
        let (
            root,
            vs_bytes,
            ps_bytes,
            elements,
            rtv_format,
            cull_mode,
            front_ccw,
            write_mask,
            num_rts,
        ) = {
            let pso = self.kind(pso, |kind| match kind {
                Kind::Pso(p) => Some(p),
                _ => None,
            })?;
            if pso.compute || pso.mesh_pipeline.is_some() {
                return Err(E_INVALIDARG);
            }
            (
                pso.root,
                pso.vs.clone(),
                pso.ps.clone(),
                pso.input_elements.clone(),
                pso.rtv_format,
                pso.cull_mode,
                pso.front_ccw,
                pso.write_mask,
                pso.num_rts,
            )
        };
        let signature = self
            .kind(root, |kind| match kind {
                Kind::RootSig(sig) => Some(sig),
                _ => None,
            })?
            .clone();
        if render_targets.len() != num_rts as usize {
            return Err(E_INVALIDARG);
        }
        let [rt_handle] = render_targets else {
            return Err(E_INVALIDARG);
        };
        let (rt_resource, _) = self.view_at(*rt_handle)?;
        let (width, height, format) = {
            let r = self.kind(rt_resource, |k| match k {
                Kind::Resource(r) => Some(r),
                _ => None,
            })?;
            if r.state != STATE_RENDER_TARGET {
                return Err(E_FAIL);
            }
            if r.dimension_buffer || r.width == 0 || r.width > 512 || r.height > 512 {
                return Err(E_INVALIDARG);
            }
            if r.format != rtv_format {
                return Err(E_INVALIDARG);
            }
            (r.width as usize, r.height as usize, r.format)
        };
        // Gather input-assembler streams: signature register zero is the
        // position stream, register one the auxiliary stream.
        let container = xenora_dxbc::container::Container::parse(&vs_bytes).map_err(|_| E_FAIL)?;
        let vs_inputs = container.input_signature().map_err(|_| E_FAIL)?;
        let count = vertices as usize;
        let mut streams = [
            vec![[0.0f32, 0.0, 0.0, 1.0]; count],
            vec![[0.0f32, 0.0, 0.0, 1.0]; count],
        ];
        if elements.len() > 2 {
            return Err(E_NOTIMPL);
        }
        for element in &elements {
            let input = vs_inputs
                .iter()
                .find(|input| {
                    input.system_value == 0
                        && input.semantic_index == element.semantic_index
                        && input.name.eq_ignore_ascii_case(&element.semantic)
                })
                .ok_or(E_INVALIDARG)?;
            let stream = streams.get_mut(input.register as usize).ok_or(E_NOTIMPL)?;
            let width_bytes = match element.format {
                2 => 16usize,
                6 => 12,
                16 => 8,
                28 | 41 | 42 => 4,
                _ => return Err(E_NOTIMPL),
            };
            let (gpuva, size, stride) = *vertex_buffers.get(&element.slot).ok_or(E_INVALIDARG)?;
            if stride as usize != 0 && (stride as usize) < element.offset as usize + width_bytes {
                return Err(E_INVALIDARG);
            }
            let vb_resource = self.resource_by_gpuva(gpuva)?;
            let data = {
                let r = self.kind(vb_resource, |k| match k {
                    Kind::Resource(r) => Some(r),
                    _ => None,
                })?;
                let base = (gpuva - r.gpuva) as usize;
                if size as usize > r.bytes.len().saturating_sub(base) {
                    return Err(E_INVALIDARG);
                }
                r.bytes[base..base + size as usize].to_vec()
            };
            for (out, n) in stream.iter_mut().zip(0..count) {
                let vertex = if let Some((indices, start_index, base_vertex)) = indexed {
                    let logical = start_index.checked_add(n as u32).ok_or(E_INVALIDARG)? as usize;
                    let index = *indices.get(logical).ok_or(E_INVALIDARG)?;
                    let vertex = i64::from(base_vertex) + i64::from(index);
                    usize::try_from(vertex).map_err(|_| E_INVALIDARG)?
                } else {
                    start as usize + n
                };
                let offset = vertex
                    .checked_mul(stride as usize)
                    .and_then(|v| v.checked_add(element.offset as usize))
                    .ok_or(E_INVALIDARG)?;
                let bytes = data.get(offset..offset + width_bytes).ok_or(E_INVALIDARG)?;
                let mut value = [0.0f32, 0.0, 0.0, 1.0];
                match element.format {
                    2 | 6 | 16 | 41 => {
                        let components = width_bytes / 4;
                        for (c, chunk) in
                            bytes.as_chunks::<4>().0.iter().take(components).enumerate()
                        {
                            value[c] = f32::from_bits(u32::from_le_bytes(*chunk));
                        }
                    }
                    28 => {
                        for (c, byte) in bytes.iter().take(4).enumerate() {
                            value[c] = f32::from(*byte) / 255.0;
                        }
                    }
                    42 => {
                        value[0] = f32::from_bits(u32::from_le_bytes(
                            bytes[0..4].try_into().expect("uint"),
                        ));
                        value[3] = 1.0;
                    }
                    _ => return Err(E_NOTIMPL),
                }
                *out = value;
            }
        }
        // Vertex constants arrive through the graphics root constants, per
        // the root signature parameters in order.
        let mut cbv_words: Vec<u32> = Vec::new();
        for (index, parameter) in signature.parameters.iter().enumerate() {
            if let crate::root_signature_codec::Binding::Constants { count, .. } =
                &parameter.binding
            {
                let bound = graphics_constants
                    .get(&(index as u32))
                    .cloned()
                    .unwrap_or_default();
                cbv_words.extend(bound.iter().take(*count as usize));
                while cbv_words.len() < *count as usize {
                    cbv_words.push(0);
                }
            }
        }
        let color = {
            let r = self.kind(rt_resource, |k| match k {
                Kind::Resource(r) => Some(r),
                _ => None,
            })?;
            let mut bytes = r.bytes.clone();
            if format == 87 {
                for pixel in bytes.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
            }
            bytes
        };
        let inputs = RasterInputs {
            vertices: &streams[0],
            auxiliary: &streams[1],
            vertex_cbv: &cbv_words,
            extent: [width, height],
            color: &color,
            depth: None,
            texture: None,
        };
        let cull = match cull_mode {
            1 => CullMode::None,
            2 => CullMode::Front,
            3 => CullMode::Back,
            _ => return Err(E_INVALIDARG),
        };
        let raster = RasterState {
            viewport,
            scissor: None,
            cull,
            front_counter_clockwise: front_ccw,
            depth_compare: None,
            depth_write: false,
            blend: BlendState {
                enabled: false,
                write_mask,
                alpha: AlphaBlend::OneZero,
            },
            sampler: SamplerState {
                filter: xenora_dxbc::interp::Filter::Point,
                address_u: xenora_dxbc::interp::AddressMode::Clamp,
                address_v: xenora_dxbc::interp::AddressMode::Clamp,
            },
        };
        let vs = container.shader().map_err(|_| E_FAIL)?;
        let ps_container =
            xenora_dxbc::container::Container::parse(&ps_bytes).map_err(|_| E_FAIL)?;
        let ps = ps_container.shader().map_err(|_| E_FAIL)?;
        let result = render_bound(&vs, &ps, &inputs, &raster).map_err(|_| E_FAIL)?;
        let mut bytes = result.color;
        if format == 87 {
            for pixel in bytes.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        if let Kind::Resource(r) = &mut self.live_mut(rt_resource).ok_or(E_INVALIDARG)?.kind {
            if r.bytes.len() != bytes.len() {
                return Err(E_FAIL);
            }
            r.bytes = bytes;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_copy_texture(
        &mut self,
        dst_resource: u64,
        dst_buffer: bool,
        footprint: (u64, u32, u32, u32),
        src_resource: u64,
        src_buffer: bool,
        src_footprint: (u64, u32, u32, u32),
    ) -> Result<(), u64> {
        // Bounded to full copies between a tightly packed texture and a
        // linear buffer footprint with the documented 256-byte row pitch.
        if dst_buffer == src_buffer {
            return Err(E_NOTIMPL);
        }
        let (texture, buffer, pitch, width, height, to_buffer) = if dst_buffer {
            let (offset, w, h, row_pitch) = footprint;
            let _ = src_footprint;
            (src_resource, dst_resource, (offset, row_pitch), w, h, true)
        } else {
            let (offset, w, h, row_pitch) = src_footprint;
            (dst_resource, src_resource, (offset, row_pitch), w, h, false)
        };
        let (tw, th, tex_state) = {
            let r = self.kind(texture, |k| match k {
                Kind::Resource(r) => Some(r),
                _ => None,
            })?;
            if r.dimension_buffer {
                return Err(E_INVALIDARG);
            }
            (r.width as usize, r.height as usize, r.state)
        };
        if width as usize != tw || height as usize != th {
            return Err(E_NOTIMPL);
        }
        let required = if to_buffer {
            STATE_COPY_SOURCE
        } else {
            STATE_COPY_DEST
        };
        if tex_state != required {
            return Err(E_FAIL);
        }
        let (offset, row_pitch) = pitch;
        let row_bytes = tw * 4;
        if row_pitch as usize != 0 && (row_pitch as usize) < row_bytes {
            return Err(E_INVALIDARG);
        }
        let pitch = if row_pitch == 0 {
            row_bytes
        } else {
            row_pitch as usize
        };
        let texture_bytes = {
            let r = self.kind(texture, |k| match k {
                Kind::Resource(r) => Some(r),
                _ => None,
            })?;
            r.bytes.clone()
        };
        let total = offset as usize + pitch * th.max(1);
        let buffer_len = {
            let r = self.kind(buffer, |k| match k {
                Kind::Resource(r) => Some(r),
                _ => None,
            })?;
            if !r.dimension_buffer {
                return Err(E_INVALIDARG);
            }
            r.bytes.len()
        };
        if total > buffer_len + pitch - row_bytes && th > 0 {
            // The last row carries no padding.
            if offset as usize + pitch * (th - 1) + row_bytes > buffer_len {
                return Err(E_INVALIDARG);
            }
        }
        let buffer_bytes = {
            let r = self.kind(buffer, |k| match k {
                Kind::Resource(r) => Some(r),
                _ => None,
            })?;
            r.bytes.clone()
        };
        let mut texture_out = texture_bytes.clone();
        let mut buffer_out = buffer_bytes.clone();
        for row in 0..th {
            let tex_at = row * row_bytes;
            let buf_at = offset as usize + row * pitch;
            if to_buffer {
                let end = buf_at + row_bytes;
                if end > buffer_out.len() {
                    return Err(E_INVALIDARG);
                }
                buffer_out[buf_at..end].copy_from_slice(&texture_bytes[tex_at..tex_at + row_bytes]);
            } else {
                let end = buf_at + row_bytes;
                if end > buffer_bytes.len() {
                    return Err(E_INVALIDARG);
                }
                texture_out[tex_at..tex_at + row_bytes].copy_from_slice(&buffer_bytes[buf_at..end]);
            }
        }
        if let Kind::Resource(r) = &mut self.live_mut(texture).ok_or(E_INVALIDARG)?.kind {
            r.bytes = texture_out;
        }
        if let Kind::Resource(r) = &mut self.live_mut(buffer).ok_or(E_INVALIDARG)?.kind {
            r.bytes = buffer_out;
        }
        Ok(())
    }

    fn copy_bytes(
        &mut self,
        dst: u64,
        dst_offset: u64,
        src: u64,
        src_offset: u64,
        size: u64,
    ) -> Result<(), u64> {
        if size > 64 * 1024 * 1024 {
            return Err(E_INVALIDARG);
        }
        // Barrier validation: destination must admit write, source read.
        let dst_state = self
            .kind(dst, |kind| match kind {
                Kind::Resource(r) => Some(r),
                _ => None,
            })
            .map_err(|_| E_INVALIDARG)?
            .state;
        let src_state = self
            .kind(src, |kind| match kind {
                Kind::Resource(r) => Some(r),
                _ => None,
            })
            .map_err(|_| E_INVALIDARG)?
            .state;
        if dst_state & STATE_COPY_DEST == 0 && dst_state != STATE_COPY_DEST {
            // Common or copy-dest only; anything else is a barrier violation.
            if dst_state != STATE_COMMON {
                return Err(E_FAIL);
            }
        }
        if src_state & STATE_COPY_SOURCE == 0
            && src_state != STATE_COPY_SOURCE
            && src_state != STATE_COMMON
            && src_state & STATE_GENERIC_READ != STATE_GENERIC_READ
        {
            return Err(E_FAIL);
        }
        let src_bytes = {
            let resource = self.kind(src, |kind| match kind {
                Kind::Resource(r) => Some(r),
                _ => None,
            })?;
            let start = src_offset as usize;
            let end = start.checked_add(size as usize).ok_or(E_INVALIDARG)?;
            resource.bytes.get(start..end).ok_or(E_INVALIDARG)?.to_vec()
        };
        let dst_resource = match self.live_mut(dst).map(|object| &mut object.kind) {
            Some(Kind::Resource(r)) => r,
            _ => return Err(E_INVALIDARG),
        };
        let start = dst_offset as usize;
        let end = start.checked_add(src_bytes.len()).ok_or(E_INVALIDARG)?;
        if end > dst_resource.bytes.len() {
            return Err(E_INVALIDARG);
        }
        dst_resource.bytes[start..end].copy_from_slice(&src_bytes);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn resource_gpuva(&self, address: u64) -> Result<u64, u64> {
        Ok(self
            .kind(address, |kind| match kind {
                Kind::Resource(resource) => Some(resource),
                _ => None,
            })?
            .gpuva)
    }

    fn resource_words_from_gpuva(&self, gpuva: u64) -> Result<(u64, usize, Vec<u32>), u64> {
        let resource_address = self.resource_by_gpuva(gpuva)?;
        let resource = self.kind(resource_address, |kind| match kind {
            Kind::Resource(resource) => Some(resource),
            _ => None,
        })?;
        let offset = gpuva.checked_sub(resource.gpuva).ok_or(E_INVALIDARG)? as usize;
        let bytes = resource.bytes.get(offset..).ok_or(E_INVALIDARG)?;
        let words = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| u32::from_le_bytes(*chunk))
            .collect();
        Ok((resource_address, offset, words))
    }

    fn table_view(
        &self,
        signature: &RootSignature,
        tables: &BTreeMap<u32, u64>,
        view_kind: u32,
        register: u32,
        space: u32,
    ) -> Result<Option<View>, u64> {
        // Public D3D12 descriptor-range kinds are SRV=0, UAV=1, CBV=2 and
        // sampler=3. The internal view kinds are SRV=0, CBV=1 and UAV=2.
        let range_kind = match view_kind {
            0 => 0,
            1 => 2,
            2 => 1,
            _ => return Err(E_INVALIDARG),
        };
        for (parameter_index, parameter) in signature.parameters.iter().enumerate() {
            let Binding::Table(ranges) = &parameter.binding else {
                continue;
            };
            let mut cursor = 0u32;
            for range in ranges {
                let start = if range.offset == u32::MAX {
                    cursor
                } else {
                    range.offset
                };
                cursor = start.checked_add(range.count).ok_or(E_INVALIDARG)?;
                if range.kind != range_kind
                    || range.space != space
                    || register < range.register
                    || register >= range.register + range.count
                {
                    continue;
                }
                let handle = tables
                    .get(&(parameter_index as u32))
                    .copied()
                    .ok_or(E_FAIL)?;
                let heap_address = handle & !0xffff;
                let base_index = ((handle & 0xffff) / 32) as u32;
                let descriptor_index = base_index
                    .checked_add(start)
                    .and_then(|index| index.checked_add(register - range.register))
                    .ok_or(E_INVALIDARG)?;
                let view = {
                    let heap = self.kind(heap_address, |kind| match kind {
                        Kind::Heap(heap) => Some(heap),
                        _ => None,
                    })?;
                    heap.entries.get(&descriptor_index).cloned()
                }
                .ok_or(E_FAIL)?;
                if view.kind != view_kind {
                    return Err(E_INVALIDARG);
                }
                return Ok(Some(view));
            }
        }
        Ok(None)
    }

    fn compute_ray_scene(&self, tlas_address: u64) -> Option<ComputeRayScene> {
        let tlas = self.acceleration_structures.get(&tlas_address)?;
        if tlas.ty != 0 {
            return None;
        }
        let mut blas = Vec::<(Vec<[[f32; 3]; 3]>, bool)>::new();
        let mut indices = BTreeMap::new();
        let mut instances = Vec::with_capacity(tlas.instances.len());
        for instance in &tlas.instances {
            let index = if let Some(index) = indices.get(&instance.blas) {
                *index
            } else {
                let bottom = self.acceleration_structures.get(&instance.blas)?;
                if bottom.ty != 1 || bottom.triangles.is_empty() {
                    return None;
                }
                let index = blas.len() as u32;
                blas.push((bottom.triangles.clone(), bottom.opaque));
                indices.insert(instance.blas, index);
                index
            };
            instances.push(ComputeRayInstance {
                transform: instance.transform,
                structure_index: index,
                mask: instance.mask,
            });
        }
        Some(ComputeRayScene { blas, instances })
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_dxil_compute_dispatch(
        &mut self,
        module: &xenora_dxil::dxil::Module,
        signature: &RootSignature,
        groups: [u32; 3],
        constants: &BTreeMap<u32, Vec<u32>>,
        tables: &BTreeMap<u32, u64>,
        direct_cbv: &BTreeMap<u32, u64>,
        direct_srv: &BTreeMap<u32, u64>,
        direct_uav: &BTreeMap<u32, u64>,
    ) -> Result<(), u64> {
        fn put_sparse(bindings: &mut Vec<Vec<u32>>, binding: u32, words: Vec<u32>) {
            let index = binding as usize;
            if bindings.len() <= index {
                bindings.resize(index + 1, Vec::new());
            }
            bindings[index] = words;
        }
        fn descriptor_root(
            signature: &RootSignature,
            kind: u32,
            register: u32,
            space: u32,
        ) -> Option<u32> {
            signature
                .parameters
                .iter()
                .enumerate()
                .find_map(|(index, parameter)| match &parameter.binding {
                    Binding::Descriptor {
                        kind: parameter_kind,
                        register: parameter_register,
                        space: parameter_space,
                        ..
                    } if *parameter_kind == kind
                        && *parameter_register == register
                        && *parameter_space == space =>
                    {
                        Some(index as u32)
                    }
                    _ => None,
                })
        }

        fn constants_root(
            signature: &RootSignature,
            register: u32,
            space: u32,
        ) -> Option<(u32, u32)> {
            signature
                .parameters
                .iter()
                .enumerate()
                .find_map(|(index, parameter)| match &parameter.binding {
                    Binding::Constants {
                        register: parameter_register,
                        space: parameter_space,
                        count,
                    } if *parameter_register == register && *parameter_space == space => {
                        Some((index as u32, *count))
                    }
                    _ => None,
                })
        }

        let mut bindings = xenora_dxil::interp::Bindings::default();
        let mut ray_scene = None;
        let mut uav_writes = Vec::new();
        for resource in &module.resources {
            match resource.class {
                // SRV. Shape 16 is the bounded DXIL acceleration-structure
                // resource; other shapes are treated as raw/structured words.
                0 if resource.shape == 16 => {
                    let root = descriptor_root(signature, 3, resource.binding, resource.space)
                        .ok_or(E_INVALIDARG)?;
                    let gpuva = direct_srv.get(&root).copied().ok_or(E_FAIL)?;
                    let tlas = self
                        .software_tlas
                        .get(&gpuva)
                        .copied()
                        .ok_or(E_INVALIDARG)?;
                    bindings.raytracing = Some(Arc::new(D3d12RayBackend {
                        software: Arc::clone(&self.software_raytracing),
                        tlas,
                    }));
                    ray_scene = self.compute_ray_scene(gpuva);
                }
                0 => {
                    if let Some(root) =
                        descriptor_root(signature, 3, resource.binding, resource.space)
                    {
                        let gpuva = direct_srv.get(&root).copied().ok_or(E_FAIL)?;
                        let (_, _, words) = self.resource_words_from_gpuva(gpuva)?;
                        put_sparse(&mut bindings.srv, resource.binding, words);
                    } else {
                        let view = self
                            .table_view(signature, tables, 0, resource.binding, resource.space)?
                            .ok_or(E_INVALIDARG)?;
                        let gpuva = self.resource_gpuva(view.resource)?;
                        let (_, _, words) = self.resource_words_from_gpuva(gpuva)?;
                        put_sparse(&mut bindings.srv, resource.binding, words);
                    }
                }
                1 => {
                    let (address, offset, words) = if let Some(root) =
                        descriptor_root(signature, 4, resource.binding, resource.space)
                    {
                        let gpuva = direct_uav.get(&root).copied().ok_or(E_FAIL)?;
                        self.resource_words_from_gpuva(gpuva)?
                    } else {
                        let view = self
                            .table_view(signature, tables, 2, resource.binding, resource.space)?
                            .ok_or(E_INVALIDARG)?;
                        self.resource_words_from_gpuva(self.resource_gpuva(view.resource)?)?
                    };
                    uav_writes.push((address, offset, resource.binding as usize));
                    put_sparse(&mut bindings.uav, resource.binding, words);
                }
                2 => {
                    if let Some(root) =
                        descriptor_root(signature, 2, resource.binding, resource.space)
                    {
                        let gpuva = direct_cbv.get(&root).copied().ok_or(E_FAIL)?;
                        let (_, _, words) = self.resource_words_from_gpuva(gpuva)?;
                        put_sparse(&mut bindings.cbv, resource.binding, words);
                    } else if let Some((root, count)) =
                        constants_root(signature, resource.binding, resource.space)
                    {
                        let bound = constants.get(&root).cloned().unwrap_or_default();
                        let mut words = bound
                            .iter()
                            .copied()
                            .take(count as usize)
                            .collect::<Vec<_>>();
                        words.resize(count as usize, 0);
                        put_sparse(&mut bindings.cbv, resource.binding, words);
                    } else {
                        let view = self
                            .table_view(signature, tables, 1, resource.binding, resource.space)?
                            .ok_or(E_INVALIDARG)?;
                        let gpuva = self.resource_gpuva(view.resource)?;
                        let (_, _, words) = self.resource_words_from_gpuva(gpuva)?;
                        put_sparse(&mut bindings.cbv, resource.binding, words);
                    }
                }
                _ => return Err(E_NOTIMPL),
            }
        }
        // Execution classification is decided before execution and recorded
        // exactly once output commits. CPU execution is never reported as
        // native GPU execution.
        let mut executed = false;
        let mut reference_fallback = false;
        if let Some(backend) = self.compute_backend.clone() {
            match backend.execute_compute(module, groups, &mut bindings, ray_scene.as_ref()) {
                Ok(ComputeBackendOutcome::Executed) => executed = true,
                Ok(ComputeBackendOutcome::Unsupported) => reference_fallback = true,
                Err(_) => return Err(E_FAIL),
            }
        }
        if !executed {
            xenora_dxil::interp::dispatch(module, &mut bindings, groups, 32).map_err(|_| E_FAIL)?;
        }
        for (address, offset, binding) in uav_writes {
            let Some(words) = bindings.uav.get(binding) else {
                return Err(E_FAIL);
            };
            let mut bytes = Vec::with_capacity(words.len() * 4);
            for word in words {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            let resource = self.kind(address, |kind| match kind {
                Kind::Resource(resource) => Some(resource),
                _ => None,
            })?;
            let end = offset.checked_add(bytes.len()).ok_or(E_INVALIDARG)?;
            if end > resource.bytes.len() {
                return Err(E_INVALIDARG);
            }
            if let Kind::Resource(resource) = &mut self.live_mut(address).ok_or(E_INVALIDARG)?.kind
            {
                resource.bytes[offset..end].copy_from_slice(&bytes);
            }
        }
        if executed {
            self.evidence.compute_native += 1;
        } else if reference_fallback {
            self.evidence.compute_reference_fallback += 1;
        } else {
            self.evidence.compute_reference += 1;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_dispatch(
        &mut self,
        pso: u64,
        groups: [u32; 3],
        constants: &BTreeMap<u32, Vec<u32>>,
        tables: &BTreeMap<u32, u64>,
        direct_cbv: &BTreeMap<u32, u64>,
        direct_srv: &BTreeMap<u32, u64>,
        direct_uav: &BTreeMap<u32, u64>,
        list_address: u64,
    ) -> Result<(), u64> {
        let (root, shader_bytes, compute_dxil) = {
            let pso = self.kind(pso, |kind| match kind {
                Kind::Pso(p) => Some(p),
                _ => None,
            })?;
            if !pso.compute {
                return Err(E_INVALIDARG);
            }
            (pso.root, pso.shader.clone(), pso.compute_dxil.clone())
        };
        let signature = self
            .kind(root, |kind| match kind {
                Kind::RootSig(sig) => Some(sig),
                _ => None,
            })?
            .clone();
        if let Some(module) = compute_dxil {
            return self.execute_dxil_compute_dispatch(
                &module, &signature, groups, constants, tables, direct_cbv, direct_srv, direct_uav,
            );
        }
        // Bind apertures per the root signature parameters, in order.
        let mut constant_words: Vec<u32> = Vec::new();
        let mut srv_words: Vec<u32> = Vec::new();
        let mut uav_words: Vec<u32> = Vec::new();
        let mut uav_resource: Option<u64> = None;
        for (index, parameter) in signature.parameters.iter().enumerate() {
            let index = index as u32;
            match &parameter.binding {
                Binding::Constants { count, .. } => {
                    let bound = constants.get(&index).cloned().unwrap_or_default();
                    constant_words.extend(bound.iter().take(*count as usize));
                    while constant_words.len() < *count as usize {
                        constant_words.push(0);
                    }
                }
                Binding::Descriptor { kind, .. } => {
                    let gpuva = match kind {
                        2 => direct_cbv.get(&index).copied(),
                        3 => direct_srv.get(&index).copied(),
                        _ => direct_uav.get(&index).copied(),
                    };
                    if let Some(gpuva) = gpuva {
                        let resource_address = self.resource_by_gpuva(gpuva)?;
                        let (bytes, base) = {
                            let r = self.kind(resource_address, |k| match k {
                                Kind::Resource(r) => Some(r),
                                _ => None,
                            })?;
                            let offset = (gpuva - r.gpuva) as usize;
                            let words: Vec<u32> = r
                                .bytes
                                .get(offset..)
                                .ok_or(E_INVALIDARG)?
                                .as_chunks::<4>()
                                .0
                                .iter()
                                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                                .collect();
                            (words, resource_address)
                        };
                        let _ = base;
                        match kind {
                            3 => srv_words = bytes,
                            2 => constant_words = bytes,
                            _ => {
                                uav_words = bytes;
                                uav_resource = Some(resource_address);
                            }
                        }
                    }
                }
                Binding::Table(ranges) => {
                    let handle = tables.get(&index).copied().ok_or(E_FAIL)?;
                    for range in ranges {
                        let heap_address = handle & !0xffff;
                        let base_index = ((handle & 0xffff) / 32) as u32;
                        let entries: Vec<View> = {
                            let heap = self.kind(heap_address, |k| match k {
                                Kind::Heap(h) => Some(h),
                                _ => None,
                            })?;
                            (0..range.count)
                                .filter_map(|n| heap.entries.get(&(base_index + n)).cloned())
                                .collect()
                        };
                        if entries.len() != range.count as usize {
                            return Err(E_FAIL);
                        }
                        for view in entries {
                            let words = {
                                let r = self.kind(view.resource, |k| match k {
                                    Kind::Resource(r) => Some(r),
                                    _ => None,
                                })?;
                                // Barrier validation per role.
                                if view.kind == 2 && r.state & STATE_UNORDERED_ACCESS == 0 {
                                    return Err(E_FAIL);
                                }
                                if view.kind == 0
                                    && r.state & (STATE_NON_PIXEL_SRV | STATE_PIXEL_SRV) == 0
                                {
                                    return Err(E_FAIL);
                                }
                                r.bytes
                                    .as_chunks::<4>()
                                    .0
                                    .iter()
                                    .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                                    .collect::<Vec<u32>>()
                            };
                            match view.kind {
                                1 => constant_words = words,
                                0 => srv_words = words,
                                _ => {
                                    uav_words = words;
                                    uav_resource = Some(view.resource);
                                }
                            }
                        }
                    }
                }
            }
        }
        let shader = xenora_dxbc::container::Container::parse(&shader_bytes)
            .and_then(|c| c.shader())
            .map_err(|_| E_INVALIDARG)?;
        let result = xenora_dxbc::interp::execute_compute_bound(
            &shader,
            &constant_words,
            &srv_words,
            &uav_words,
            groups,
        )
        .map_err(|_| E_FAIL)?;
        if let Some(uav) = uav_resource {
            let mut bytes = Vec::with_capacity(result.len() * 4);
            for word in result {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            if let Kind::Resource(r) = &mut self.live_mut(uav).ok_or(E_INVALIDARG)?.kind {
                let end = bytes.len().min(r.bytes.len());
                r.bytes[..end].copy_from_slice(&bytes[..end]);
            }
        }
        let _ = list_address;
        Ok(())
    }

    fn resource_bytes(&self, address: u64, offset: u64, size: u64) -> Result<Vec<u8>, u64> {
        let resource = self.kind(address, |kind| match kind {
            Kind::Resource(resource) if resource.dimension_buffer => Some(resource),
            _ => None,
        })?;
        let end = offset.checked_add(size).ok_or(E_INVALIDARG)?;
        if end > resource.bytes.len() as u64 {
            return Err(E_INVALIDARG);
        }
        Ok(resource.bytes[offset as usize..end as usize].to_vec())
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_indirect(
        &mut self,
        signature_address: u64,
        max_commands: u32,
        argument_buffer: u64,
        argument_offset: u64,
        count_buffer: u64,
        count_offset: u64,
        pso: u64,
        constants: &mut BTreeMap<u32, Vec<u32>>,
        tables: &mut BTreeMap<u32, u64>,
        direct_cbv: &mut BTreeMap<u32, u64>,
        direct_srv: &mut BTreeMap<u32, u64>,
        direct_uav: &mut BTreeMap<u32, u64>,
        graphics_constants: &mut BTreeMap<u32, Vec<u32>>,
        vertex_buffers: &mut BTreeMap<u32, (u64, u32, u32)>,
        index_buffer: &mut Option<(u64, u32, u32)>,
        topology: u32,
        viewport: Option<[f32; 6]>,
        render_targets: &[u64],
        descriptor_heaps: &[u64],
        list_address: u64,
    ) -> Result<(), u64> {
        let signature = self
            .kind(signature_address, |kind| match kind {
                Kind::CommandSignature(signature) => Some(signature),
                _ => None,
            })?
            .clone();
        if max_commands > indirect::MAX_INDIRECT_COMMANDS {
            return Err(E_INVALIDARG);
        }
        let count = if count_buffer == 0 {
            max_commands
        } else {
            let bytes = self.resource_bytes(count_buffer, count_offset, 4)?;
            u32::from_le_bytes(bytes.try_into().expect("four count bytes"))
        };
        if count > max_commands {
            return Err(E_INVALIDARG);
        }
        for command_index in 0..count {
            let offset = argument_offset
                .checked_add(u64::from(command_index) * u64::from(signature.byte_stride))
                .ok_or(E_INVALIDARG)?;
            let record =
                self.resource_bytes(argument_buffer, offset, u64::from(signature.byte_stride))?;
            let mut next_constants = constants.clone();
            let mut next_graphics = graphics_constants.clone();
            let mut next_cbv = direct_cbv.clone();
            let mut next_srv = direct_srv.clone();
            let mut next_uav = direct_uav.clone();
            let mut next_vertices = vertex_buffers.clone();
            let mut next_index = *index_buffer;
            for argument in &signature.arguments {
                match argument.kind {
                    IndirectArgumentKind::Constant {
                        root,
                        offset: destination,
                        count: word_count,
                    } => {
                        let mut values = Vec::with_capacity(word_count as usize);
                        for word_index in 0..word_count {
                            values.push(signature.word(&record, argument, word_index)?);
                        }
                        let target = match signature.action {
                            IndirectAction::Dispatch | IndirectAction::DispatchMesh => {
                                &mut next_constants
                            }
                            IndirectAction::Draw | IndirectAction::DrawIndexed => {
                                &mut next_graphics
                            }
                        };
                        let entry = target.entry(root).or_default();
                        let start = destination as usize;
                        let end = start + values.len();
                        if entry.len() < end {
                            entry.resize(end, 0);
                        }
                        entry[start..end].copy_from_slice(&values);
                    }
                    IndirectArgumentKind::ConstantBufferView { root } => {
                        next_cbv.insert(root, signature.u64(&record, argument)?);
                    }
                    IndirectArgumentKind::ShaderResourceView { root } => {
                        next_srv.insert(root, signature.u64(&record, argument)?);
                    }
                    IndirectArgumentKind::UnorderedAccessView { root } => {
                        next_uav.insert(root, signature.u64(&record, argument)?);
                    }
                    IndirectArgumentKind::VertexBufferView { slot } => {
                        let gpuva = signature.u64(&record, argument)?;
                        let size = signature.word(&record, argument, 2)?;
                        let stride = signature.word(&record, argument, 3)?;
                        next_vertices.insert(slot, (gpuva, size, stride));
                    }
                    IndirectArgumentKind::IndexBufferView => {
                        let gpuva = signature.u64(&record, argument)?;
                        let size = signature.word(&record, argument, 2)?;
                        let format = signature.word(&record, argument, 3)?;
                        next_index = Some((gpuva, size, format));
                    }
                    IndirectArgumentKind::IncrementingConstant { root, offset } => {
                        let target = match signature.action {
                            IndirectAction::Dispatch | IndirectAction::DispatchMesh => {
                                &mut next_constants
                            }
                            IndirectAction::Draw | IndirectAction::DrawIndexed => {
                                &mut next_graphics
                            }
                        };
                        let entry = target.entry(root).or_default();
                        if entry.len() <= offset as usize {
                            entry.resize(offset as usize + 1, 0);
                        }
                        entry[offset as usize] = command_index;
                    }
                    IndirectArgumentKind::Action(_) => {}
                }
            }
            match signature.action {
                IndirectAction::Dispatch => {
                    let action = signature
                        .arguments
                        .iter()
                        .find(|argument| matches!(argument.kind, IndirectArgumentKind::Action(_)))
                        .ok_or(E_INVALIDARG)?;
                    let x = signature.word(&record, action, 0)?;
                    let y = signature.word(&record, action, 1)?;
                    let z = signature.word(&record, action, 2)?;
                    self.execute_dispatch(
                        pso,
                        [x, y, z],
                        &next_constants,
                        tables,
                        &next_cbv,
                        &next_srv,
                        &next_uav,
                        list_address,
                    )?;
                }
                IndirectAction::Draw => {
                    let action = signature
                        .arguments
                        .iter()
                        .find(|argument| matches!(argument.kind, IndirectArgumentKind::Action(_)))
                        .ok_or(E_INVALIDARG)?;
                    let vertices = signature.word(&record, action, 0)?;
                    let instances = signature.word(&record, action, 1)?;
                    let start = signature.word(&record, action, 2)?;
                    let first_instance = signature.word(&record, action, 3)?;
                    if instances != 1 || first_instance != 0 {
                        return Err(E_NOTIMPL);
                    }
                    self.execute_draw(
                        pso,
                        vertices,
                        start,
                        &next_graphics,
                        &next_vertices,
                        topology,
                        viewport.ok_or(E_FAIL)?,
                        render_targets,
                        None,
                    )?;
                }
                IndirectAction::DispatchMesh => {
                    let action = signature
                        .arguments
                        .iter()
                        .find(|argument| matches!(argument.kind, IndirectArgumentKind::Action(_)))
                        .ok_or(E_INVALIDARG)?;
                    let x = signature.word(&record, action, 0)?;
                    let y = signature.word(&record, action, 1)?;
                    let z = signature.word(&record, action, 2)?;
                    self.execute_mesh(pso, [x, y, z], render_targets, descriptor_heaps)?;
                }
                IndirectAction::DrawIndexed => {
                    let action = signature
                        .arguments
                        .iter()
                        .find(|argument| matches!(argument.kind, IndirectArgumentKind::Action(_)))
                        .ok_or(E_INVALIDARG)?;
                    let indices = signature.word(&record, action, 0)?;
                    let instances = signature.word(&record, action, 1)?;
                    let start_index = signature.word(&record, action, 2)?;
                    let base_vertex = signature.word(&record, action, 3)? as i32;
                    let start_instance = signature.word(&record, action, 4)?;
                    if instances != 1 || start_instance != 0 {
                        return Err(E_NOTIMPL);
                    }
                    self.execute_indexed_draw(
                        pso,
                        indices,
                        start_index,
                        base_vertex,
                        &next_graphics,
                        &next_vertices,
                        next_index.ok_or(E_FAIL)?,
                        topology,
                        viewport.ok_or(E_FAIL)?,
                        render_targets,
                    )?;
                }
            }
        }
        // Public ExecuteIndirect state-leakage rules reset every binding class
        // touched by the signature to a known empty value after the call.
        for argument in &signature.arguments {
            match argument.kind {
                IndirectArgumentKind::Constant {
                    root,
                    offset: destination,
                    count,
                } => {
                    let target = match signature.action {
                        IndirectAction::Dispatch | IndirectAction::DispatchMesh => &mut *constants,
                        IndirectAction::Draw | IndirectAction::DrawIndexed => {
                            &mut *graphics_constants
                        }
                    };
                    let entry = target.entry(root).or_default();
                    let end = destination as usize + count as usize;
                    if entry.len() < end {
                        entry.resize(end, 0);
                    }
                    entry[destination as usize..end].fill(0);
                }
                IndirectArgumentKind::ConstantBufferView { root } => {
                    direct_cbv.remove(&root);
                }
                IndirectArgumentKind::ShaderResourceView { root } => {
                    direct_srv.remove(&root);
                }
                IndirectArgumentKind::UnorderedAccessView { root } => {
                    direct_uav.remove(&root);
                }
                IndirectArgumentKind::VertexBufferView { slot } => {
                    vertex_buffers.remove(&slot);
                }
                IndirectArgumentKind::IndexBufferView => {
                    *index_buffer = None;
                }
                IndirectArgumentKind::IncrementingConstant { root, offset } => {
                    let target = match signature.action {
                        IndirectAction::Dispatch | IndirectAction::DispatchMesh => &mut *constants,
                        IndirectAction::Draw | IndirectAction::DrawIndexed => {
                            &mut *graphics_constants
                        }
                    };
                    let entry = target.entry(root).or_default();
                    if entry.len() <= offset as usize {
                        entry.resize(offset as usize + 1, 0);
                    }
                    entry[offset as usize] = 0;
                }
                IndirectArgumentKind::Action(_) => {}
            }
        }
        Ok(())
    }

    fn cmdlist_invoke(
        &mut self,
        method: &str,
        args: &Win64Args,
        memory: &mut GuestMemory,
        this: u64,
    ) -> Result<u64, u64> {
        // Everything except Close/Reset/GetType requires recording state.
        let open_check = || -> Result<(), u64> {
            match self.kind(this, |kind| match kind {
                Kind::CmdList(c) => Some(c),
                _ => None,
            }) {
                Ok(list) if !list.closed => Ok(()),
                Ok(_) => Err(E_FAIL),
                Err(error) => Err(error),
            }
        };
        macro_rules! push {
            ($command:expr) => {{
                open_check()?;
                if let Kind::CmdList(list) = &mut self.live_mut(this).ok_or(E_INVALIDARG)?.kind {
                    list.commands.push($command);
                }
                Ok(S_OK)
            }};
        }
        match method {
            "GetType" => Ok(0),
            "Close" => {
                if let Kind::CmdList(list) = &mut self.live_mut(this).ok_or(E_INVALIDARG)?.kind {
                    list.closed = true;
                }
                Ok(S_OK)
            }
            "Reset" => {
                // (allocator, initialPso)
                let allocator = arg(args, memory, 1)?;
                let pso = arg(args, memory, 2)?;
                self.kind(allocator, |kind| match kind {
                    Kind::Allocator(a) => Some(a),
                    _ => None,
                })?;
                if let Kind::CmdList(list) = &mut self.live_mut(this).ok_or(E_INVALIDARG)?.kind {
                    list.closed = false;
                    list.commands.clear();
                    list.allocator = allocator;
                    list.pso = if pso != 0 { Some(pso) } else { None };
                    list.constants.clear();
                    list.tables.clear();
                }
                if let Kind::Allocator(alloc) =
                    &mut self.live_mut(allocator).ok_or(E_INVALIDARG)?.kind
                {
                    alloc.in_use = true;
                }
                Ok(S_OK)
            }
            "SetPipelineState" => push!(Command::SetPipeline(arg(args, memory, 1)?)),
            "SetComputeRoot32BitConstant" => push!(Command::SetConstant {
                index: arg(args, memory, 1)? as u32,
                value: arg(args, memory, 2)? as u32,
                offset: arg(args, memory, 3)? as u32,
            }),
            "SetComputeRoot32BitConstants" => {
                let index = arg(args, memory, 1)? as u32;
                let count = arg(args, memory, 2)? as usize;
                let data = arg(args, memory, 3)?;
                let offset = arg(args, memory, 4)? as u32;
                if count > 64 || data == 0 {
                    return Err(E_INVALIDARG);
                }
                let mut values = Vec::with_capacity(count);
                for n in 0..count {
                    values.push(
                        memory
                            .read_u32(data + n as u64 * 4)
                            .map_err(|_| E_POINTER)?,
                    );
                }
                push!(Command::SetConstants {
                    index,
                    values,
                    offset,
                })
            }
            "SetComputeRootDescriptorTable" => push!(Command::SetTable {
                index: arg(args, memory, 1)? as u32,
                handle: arg(args, memory, 2)?,
            }),
            "SetComputeRootConstantBufferView" => push!(Command::SetDirect {
                kind: 1,
                index: arg(args, memory, 1)? as u32,
                gpuva: arg(args, memory, 2)?,
            }),
            "SetComputeRootShaderResourceView" => push!(Command::SetDirect {
                kind: 2,
                index: arg(args, memory, 1)? as u32,
                gpuva: arg(args, memory, 2)?,
            }),
            "SetComputeRootUnorderedAccessView" => push!(Command::SetDirect {
                kind: 3,
                index: arg(args, memory, 1)? as u32,
                gpuva: arg(args, memory, 2)?,
            }),
            "BuildRaytracingAccelerationStructure" => {
                let desc = arg(args, memory, 1)?;
                if desc == 0 {
                    return Err(E_POINTER);
                }
                push!(Command::BuildAccelerationStructure { desc })
            }
            "EmitRaytracingAccelerationStructurePostbuildInfo" => {
                let desc = arg(args, memory, 1)?;
                let count = arg(args, memory, 2)? as u32;
                let sources = arg(args, memory, 3)?;
                if desc == 0 || count == 0 || count > 64 || sources == 0 {
                    return Err(E_INVALIDARG);
                }
                push!(Command::EmitAccelerationStructurePostbuildInfo {
                    desc,
                    count,
                    sources,
                })
            }
            "CopyRaytracingAccelerationStructure" => push!(Command::CopyAccelerationStructure {
                dst: arg(args, memory, 1)?,
                src: arg(args, memory, 2)?,
                mode: arg(args, memory, 3)? as u32,
            }),
            "DispatchMesh" => push!(Command::DispatchMesh {
                x: arg(args, memory, 1)? as u32,
                y: arg(args, memory, 2)? as u32,
                z: arg(args, memory, 3)? as u32,
            }),
            "ExecuteIndirect" => {
                // (signature, maxCommands, argumentBuffer, argumentOffset,
                // countBuffer, countBufferOffset). Validate object classes and
                // all fixed bounds at recording time; payload bytes are consumed
                // at queue execution, matching command-list ordering semantics.
                let signature = arg(args, memory, 1)?;
                let max_commands = arg(args, memory, 2)? as u32;
                let argument_buffer = arg(args, memory, 3)?;
                let argument_offset = arg(args, memory, 4)?;
                let count_buffer = arg(args, memory, 5)?;
                let count_offset = arg(args, memory, 6)?;
                if max_commands > indirect::MAX_INDIRECT_COMMANDS {
                    return Err(E_INVALIDARG);
                }
                let byte_stride = self
                    .kind(signature, |kind| match kind {
                        Kind::CommandSignature(signature) => Some(signature),
                        _ => None,
                    })?
                    .byte_stride;
                let argument_size = u64::from(byte_stride) * u64::from(max_commands);
                for (resource, offset, size, required) in [
                    (argument_buffer, argument_offset, argument_size, true),
                    (count_buffer, count_offset, 4, false),
                ] {
                    if resource == 0 && !required {
                        continue;
                    }
                    let bytes = match self.live(resource).map(|object| &object.kind) {
                        Some(Kind::Resource(resource)) if resource.dimension_buffer => {
                            resource.bytes.len() as u64
                        }
                        _ => return Err(E_INVALIDARG),
                    };
                    let end = offset.checked_add(size).ok_or(E_INVALIDARG)?;
                    if end > bytes {
                        return Err(E_INVALIDARG);
                    }
                }
                push!(Command::ExecuteIndirect {
                    signature,
                    max_commands,
                    argument_buffer,
                    argument_offset,
                    count_buffer,
                    count_offset,
                })
            }
            "Dispatch" => push!(Command::Dispatch {
                x: arg(args, memory, 1)? as u32,
                y: arg(args, memory, 2)? as u32,
                z: arg(args, memory, 3)? as u32,
            }),
            "ResourceBarrier" => {
                let count = arg(args, memory, 1)? as usize;
                let array = arg(args, memory, 2)?;
                if count == 0 || count > 32 || array == 0 {
                    return Err(E_INVALIDARG);
                }
                let mut transitions = Vec::new();
                for n in 0..count {
                    // D3D12_RESOURCE_BARRIER: type u32(0 transition), flags,
                    // then transition {resource, subresource, before, after}.
                    let base = array + n as u64 * 32;
                    let kind = memory.read_u32(base).map_err(|_| E_POINTER)?;
                    if kind != 0 {
                        continue; // UAV/aliasing barriers are admitted no-ops here.
                    }
                    let resource = memory.read_u64(base + 8).map_err(|_| E_POINTER)?;
                    let before = memory.read_u32(base + 20).map_err(|_| E_POINTER)?;
                    let after = memory.read_u32(base + 24).map_err(|_| E_POINTER)?;
                    transitions.push((resource, before, after));
                }
                push!(Command::Barrier(transitions))
            }
            "SetDescriptorHeaps" => {
                let count = arg(args, memory, 1)? as u32;
                let array = arg(args, memory, 2)?;
                if count > 2 || (count != 0 && array == 0) {
                    return Err(E_INVALIDARG);
                }
                let mut heaps = Vec::with_capacity(count as usize);
                for index in 0..count {
                    let heap = memory
                        .read_u64(array + u64::from(index) * 8)
                        .map_err(|_| E_POINTER)?;
                    let descriptor_heap = self.kind(heap, |kind| match kind {
                        Kind::Heap(heap) => Some(heap),
                        _ => None,
                    })?;
                    if !descriptor_heap.shader_visible {
                        return Err(E_INVALIDARG);
                    }
                    heaps.push(heap);
                }
                push!(Command::DescriptorHeaps(heaps))
            }
            "CopyBufferRegion" => push!(Command::CopyBuffer {
                dst: arg(args, memory, 1)?,
                dst_offset: arg(args, memory, 2)?,
                src: arg(args, memory, 3)?,
                src_offset: arg(args, memory, 4)?,
                size: arg(args, memory, 5)?,
            }),
            "CopyResource" => push!(Command::CopyResource {
                dst: arg(args, memory, 1)?,
                src: arg(args, memory, 2)?,
            }),
            "SetGraphicsRootSignature" | "SetComputeRootSignature" => {
                push!(Command::SetComputeRoot(arg(args, memory, 1)?))
            }
            "SetGraphicsRoot32BitConstants" => {
                let index = arg(args, memory, 1)? as u32;
                let count = arg(args, memory, 2)? as usize;
                let data = arg(args, memory, 3)?;
                let offset = arg(args, memory, 4)? as u32;
                if count > 64 || data == 0 {
                    return Err(E_INVALIDARG);
                }
                let mut values = Vec::with_capacity(count);
                for n in 0..count {
                    values.push(
                        memory
                            .read_u32(data + n as u64 * 4)
                            .map_err(|_| E_POINTER)?,
                    );
                }
                push!(Command::SetGraphicsConstants {
                    index,
                    values,
                    offset,
                })
            }
            "IASetVertexBuffers" => {
                let start_slot = arg(args, memory, 1)? as u32;
                let count = arg(args, memory, 2)? as usize;
                let array = arg(args, memory, 3)?;
                if count > 8 || (count > 0 && array == 0) {
                    return Err(E_INVALIDARG);
                }
                let mut views = Vec::with_capacity(count);
                for n in 0..count {
                    // D3D12_VERTEX_BUFFER_VIEW: GPUVA u64, size u32, stride u32.
                    let base = array + n as u64 * 16;
                    views.push((
                        memory.read_u64(base).map_err(|_| E_POINTER)?,
                        memory.read_u32(base + 8).map_err(|_| E_POINTER)?,
                        memory.read_u32(base + 12).map_err(|_| E_POINTER)?,
                    ));
                }
                push!(Command::VertexBuffers { start_slot, views })
            }
            "IASetPrimitiveTopology" => push!(Command::Topology(arg(args, memory, 1)? as u32)),
            "RSSetViewports" => {
                let count = arg(args, memory, 1)? as usize;
                let array = arg(args, memory, 2)?;
                if count != 1 || array == 0 {
                    return Err(E_NOTIMPL);
                }
                let mut viewport = [0.0f32; 6];
                for (n, word) in viewport.iter_mut().enumerate() {
                    *word = f32::from_bits(
                        memory
                            .read_u32(array + n as u64 * 4)
                            .map_err(|_| E_POINTER)?,
                    );
                }
                push!(Command::Viewports(vec![viewport]))
            }
            "OMSetRenderTargets" => {
                let count = arg(args, memory, 1)? as usize;
                let array = arg(args, memory, 2)?;
                // RTsSingleHandle (arg 3) and the DSV pointer (arg 4) are
                // outside this slice; a null depth pointer is required.
                if count != 1 || array == 0 || arg(args, memory, 4)? != 0 {
                    return Err(E_NOTIMPL);
                }
                let handle = memory.read_u64(array).map_err(|_| E_POINTER)?;
                push!(Command::RenderTargets {
                    handles: vec![handle],
                })
            }
            "ClearRenderTargetView" => {
                let handle = arg(args, memory, 1)?;
                let colors = arg(args, memory, 2)?;
                if colors == 0 {
                    return Err(E_POINTER);
                }
                let mut color = [0.0f32; 4];
                for (n, word) in color.iter_mut().enumerate() {
                    *word = f32::from_bits(
                        memory
                            .read_u32(colors + n as u64 * 4)
                            .map_err(|_| E_POINTER)?,
                    );
                }
                push!(Command::ClearRenderTarget { handle, color })
            }
            "IASetIndexBuffer" => {
                let desc = arg(args, memory, 1)?;
                let view = if desc == 0 {
                    None
                } else {
                    let gpuva = memory.read_u64(desc).map_err(|_| E_POINTER)?;
                    let size = memory.read_u32(desc + 8).map_err(|_| E_POINTER)?;
                    let format = memory.read_u32(desc + 12).map_err(|_| E_POINTER)?;
                    if gpuva == 0 || size == 0 || !matches!(format, 42 | 57) {
                        return Err(E_INVALIDARG);
                    }
                    Some((gpuva, size, format))
                };
                push!(Command::IndexBuffer(view))
            }
            "DrawIndexedInstanced" => {
                let indices = arg(args, memory, 1)? as u32;
                let instances = arg(args, memory, 2)? as u32;
                let start_instance = arg(args, memory, 5)? as u32;
                if instances != 1 || start_instance != 0 {
                    return Err(E_NOTIMPL);
                }
                push!(Command::DrawIndexed {
                    indices,
                    start_index: arg(args, memory, 3)? as u32,
                    base_vertex: arg(args, memory, 4)? as u32 as i32,
                })
            }
            "DrawInstanced" => {
                let vertices = arg(args, memory, 1)? as u32;
                let instances = arg(args, memory, 2)? as u32;
                if instances != 1 {
                    return Err(E_NOTIMPL);
                }
                push!(Command::Draw {
                    vertices,
                    start: arg(args, memory, 3)? as u32,
                })
            }
            "CopyTextureRegion" => {
                // (dst, x, y, z, src, box) — bounded to full-resource copies
                // between a texture subresource and a linear buffer footprint.
                let dst = arg(args, memory, 1)?;
                let src = arg(args, memory, 5)?;
                if dst == 0 || src == 0 {
                    return Err(E_POINTER);
                }
                if arg(args, memory, 2)? != 0
                    || arg(args, memory, 3)? != 0
                    || arg(args, memory, 4)? != 0
                    || arg(args, memory, 6)? != 0
                {
                    return Err(E_NOTIMPL);
                }
                let read_location = |at: u64| -> Result<CopyLocation, u64> {
                    let resource = memory.read_u64(at).map_err(|_| E_POINTER)?;
                    let location_type = memory.read_u32(at + 8).map_err(|_| E_POINTER)?;
                    if location_type == 2 {
                        // Placed footprint: offset u64 @16, format @24,
                        // width @28, height @32, depth @36, row pitch @40.
                        Ok((
                            resource,
                            true,
                            (
                                memory.read_u64(at + 16).map_err(|_| E_POINTER)?,
                                memory.read_u32(at + 28).map_err(|_| E_POINTER)?,
                                memory.read_u32(at + 32).map_err(|_| E_POINTER)?,
                                memory.read_u32(at + 40).map_err(|_| E_POINTER)?,
                            ),
                        ))
                    } else if location_type == 1 {
                        Ok((resource, false, (0, 0, 0, 0)))
                    } else {
                        Err(E_NOTIMPL)
                    }
                };
                let (dst_resource, dst_buffer, footprint) = read_location(dst)?;
                let (src_resource, src_buffer, src_footprint) = read_location(src)?;
                push!(Command::CopyTexture {
                    dst_resource,
                    dst_buffer,
                    footprint,
                    src_resource,
                    src_buffer,
                    src_footprint,
                })
            }
            "ClearDepthStencilView"
            | "RSSetScissorRects"
            | "SetGraphicsRoot32BitConstant"
            | "SetGraphicsRootDescriptorTable"
            | "SetGraphicsRootConstantBufferView"
            | "SetGraphicsRootShaderResourceView"
            | "SetGraphicsRootUnorderedAccessView"
            | "ClearState"
            | "ExecuteBundle" => {
                open_check()?;
                Ok(S_OK)
            }
            _ => Ok(S_OK),
        }
    }

    fn heap_invoke(
        &mut self,
        method: &str,
        _args: &Win64Args,
        _memory: &mut GuestMemory,
        this: u64,
    ) -> Result<u64, u64> {
        match method {
            // D3D12_CPU/GPU_DESCRIPTOR_HANDLE are 8-byte trivially-copyable
            // structs: the clang x86-64 windows-gnu/msvc ABI returns them in
            // RAX with no hidden pointer. Verified by the witness; see
            // docs/runtime/d3d12-dxbc.md.
            "GetCPUDescriptorHandleForHeapStart" | "GetGPUDescriptorHandleForHeapStart" => {
                let gpu = method.starts_with("GetGPU");
                let heap = self.kind(this, |kind| match kind {
                    Kind::Heap(h) => Some(h),
                    _ => None,
                })?;
                if gpu && !heap.shader_visible {
                    return Err(E_FAIL);
                }
                Ok(this)
            }
            _ => Ok(S_OK),
        }
    }
}

thread_local! {
    static SERVICES_STATE: std::cell::RefCell<Option<Arc<ServicesState>>> =
        const { std::cell::RefCell::new(None) };
}

/// Destroy shadow xenora-graphics handles whose D3D12 owners reached zero
/// references. Queues are destroyed before devices, mirroring the canonical
/// teardown order. Strict lifetime validation in the graphics world means a
/// queue still owned by a live swapchain — teardown out of order — keeps its
/// handle instead of forcing destruction; that bounded retention ends when
/// the process exits.
fn drain_pending_shadows(state: &Arc<ServicesState>) {
    let pending = {
        let mut d = state.d3d12.lock().expect("D3D12 state");
        std::mem::take(&mut d.pending_shadows)
    };
    if pending.is_empty() {
        return;
    }
    let mut graphics = state.graphics.lock().expect("graphics state");
    for (handle, _) in pending.iter().filter(|(_, is_queue)| *is_queue) {
        let _ = graphics.destroy_command_queue(*handle);
    }
    for (handle, _) in pending.iter().filter(|(_, is_queue)| !*is_queue) {
        let _ = graphics.destroy_device(*handle);
    }
}

fn register_method(
    registry: &mut ImportRegistry,
    state: &Arc<ServicesState>,
    interface: Iface,
    method: &'static str,
) -> u64 {
    const INTERNAL: &str = "xenora_d3d12_internal.dll";
    let name = format!("{interface:?}_{method}");
    let shared = Arc::clone(state);
    registry.register_with_status(
        INTERNAL,
        &name,
        ServiceStatus::Partial,
        move |args: &Win64Args, _cpu: &mut CpuState, memory: &mut GuestMemory| {
            SERVICES_STATE.with(|cell| *cell.borrow_mut() = Some(Arc::clone(&shared)));
            let result = shared
                .d3d12
                .lock()
                .expect("D3D12 state")
                .invoke(&shared, interface, method, args, memory);
            drain_pending_shadows(&shared);
            match result {
                Ok(value) => Ok(value),
                Err(error)
                    if matches!(
                        method,
                        "AddRef" | "Release" | "EnableDebugLayer" | "GetType" | "GetNodeCount"
                    ) =>
                {
                    Err(ExitReason::ProcessExit(error as u32))
                }
                Err(error) => Ok(error),
            }
        },
    );
    let index = registry
        .service_index(INTERNAL, &name)
        .expect("registered D3D12 method");
    registry.dynamic_trampolines().expose(index)
}

pub(crate) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let tables = Iface::ALL
        .iter()
        .copied()
        .map(|interface| {
            let table = interface_methods(interface)
                .iter()
                .map(|method| register_method(registry, state, interface, method))
                .collect();
            (interface, table)
        })
        .collect();
    state.d3d12.lock().expect("D3D12 state").vtables = tables;
}

/// Install a native mesh execution backend. The deterministic CPU reference
/// remains the default validation backend for workloads outside the native
/// profile; every execution is classified in [`ExecutionEvidence`].
pub fn install_mesh_backend(state: &ServicesState, backend: Arc<dyn MeshExecutionBackend>) {
    state.d3d12.lock().expect("D3D12 state").mesh_backend = Some(backend);
}

/// Install a native compute execution backend. The deterministic CPU
/// reference remains the default validation backend for workloads outside the
/// native profile; every execution is classified in [`ExecutionEvidence`].
pub fn install_compute_backend(state: &ServicesState, backend: Arc<dyn ComputeExecutionBackend>) {
    state.d3d12.lock().expect("D3D12 state").compute_backend = Some(backend);
}

/// Whether a native mesh or compute execution backend is installed.
pub fn has_native_backends(state: &ServicesState) -> bool {
    let state = state.d3d12.lock().expect("D3D12 state");
    state.mesh_backend.is_some() || state.compute_backend.is_some()
}

/// Aggregate execution evidence for the D3D12 service. CPU execution is never
/// reported as native GPU execution.
pub fn execution_evidence(state: &ServicesState) -> ExecutionEvidence {
    state.d3d12.lock().expect("D3D12 state").evidence
}

/// Whether `address` is a live D3D12 command queue; returns the owning
/// device's COM address.
pub fn queue_device(state: &ServicesState, address: u64) -> Option<u64> {
    let d = state.d3d12.lock().expect("D3D12 state");
    match &d.live(address)?.kind {
        Kind::Queue(queue) => Some(queue.device),
        _ => None,
    }
}

/// Get or lazily create the shadow xenora-graphics queue backing DXGI
/// presentation for one live D3D12 command queue. The shadow device/queue
/// pair mirrors the D3D11 bridge: the xenora-graphics world owns swapchain
/// back buffers and presentation accounting while the D3D12 desktop slice
/// owns the byte-backed render targets the guest draws into. Locks are
/// acquired inside in graphics-then-d3d12 order; callers must not hold either.
pub fn presentation_shadow_queue(
    state: &ServicesState,
    queue_address: u64,
) -> Option<crate::graphics::GraphicsHandle> {
    let mut graphics = state.graphics.lock().expect("graphics state");
    let mut d = state.d3d12.lock().expect("D3D12 state");
    let device_address = match &d.live(queue_address)?.kind {
        Kind::Queue(queue) => {
            if let Some(handle) = queue.graphics_queue {
                return Some(handle);
            }
            queue.device
        }
        _ => return None,
    };
    let graphics_device = match &d.live(device_address)?.kind {
        Kind::Device(device) => device.graphics_device,
        _ => return None,
    };
    let graphics_device = match graphics_device {
        Some(handle) => handle,
        None => {
            let handle = graphics.create_device().ok()?;
            match &mut d.live_mut(device_address)?.kind {
                Kind::Device(device) => device.graphics_device = Some(handle),
                _ => return None,
            }
            handle
        }
    };
    let shadow = graphics
        .create_command_queue(graphics_device, crate::graphics::CommandListType::Direct)
        .ok()?;
    match &mut d.live_mut(queue_address)?.kind {
        Kind::Queue(queue) => queue.graphics_queue = Some(shadow),
        _ => return None,
    }
    Some(shadow)
}

/// Create one byte-backed present render-target resource for a swapchain
/// buffer. The resource is a tightly packed RGBA8-or-BGRA8 texture in the
/// COMMON state with a synthetic GPU virtual address, owned by the swapchain
/// through the reference the creation returns. `format` carries the DXGI
/// format value; only the bounded 28 (RGBA8) and 87 (BGRA8) profiles are
/// accepted.
pub fn create_present_resource(
    state: &ServicesState,
    memory: &mut GuestMemory,
    device_address: u64,
    width: u32,
    height: u32,
    format: u32,
) -> Result<u64, u64> {
    if !matches!(format, 28 | 87) || width == 0 || height == 0 {
        return Err(E_INVALIDARG);
    }
    let pixels = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|area| area.checked_mul(4))
        .ok_or(E_INVALIDARG)?;
    if pixels > 64 * 1024 * 1024 {
        return Err(E_INVALIDARG);
    }
    let mut d = state.d3d12.lock().expect("D3D12 state");
    let gpuva = {
        let device = match &mut d.live_mut(device_address).ok_or(E_INVALIDARG)?.kind {
            Kind::Device(device) => device,
            _ => return Err(E_INVALIDARG),
        };
        let gpuva = device.next_gpuva;
        device.next_gpuva = device
            .next_gpuva
            .checked_add(pixels.div_ceil(256).max(1) * 256)
            .ok_or(E_OUTOFMEMORY)?;
        gpuva
    };
    d.create(
        memory,
        Iface::Resource,
        Kind::Resource(Resource {
            heap_type: HEAP_DEFAULT,
            dimension_buffer: false,
            width: u64::from(width),
            height,
            depth_or_array_size: 1,
            mip_levels: 1,
            format,
            bytes: vec![0; pixels as usize],
            state: 0,
            gpuva,
            mapping: None,
        }),
    )
}

/// Copy the tightly packed pixel bytes of one live present resource. Missing
/// or non-resource addresses yield nothing rather than fabricated data.
pub fn present_resource_pixels(state: &ServicesState, resource: u64) -> Option<Vec<u8>> {
    let d = state.d3d12.lock().expect("D3D12 state");
    match &d.live(resource)?.kind {
        Kind::Resource(resource) if !resource.dimension_buffer => Some(resource.bytes.clone()),
        _ => None,
    }
}

/// Current reference count of a live swapchain present resource, or zero
/// when the address is not a live resource.
pub fn present_resource_refs(state: &ServicesState, resource: u64) -> u64 {
    let d = state.d3d12.lock().expect("D3D12 state");
    match d.live(resource) {
        Some(object) if matches!(object.kind, Kind::Resource(_)) => object.refs as u64,
        _ => 0,
    }
}

/// Add one reference to a live swapchain present resource. Returns the new
/// reference count, or zero when the address is not a live resource.
pub fn retain_present_resource(state: &ServicesState, resource: u64) -> u64 {
    let mut d = state.d3d12.lock().expect("D3D12 state");
    if !matches!(
        d.live(resource).map(|object| &object.kind),
        Some(Kind::Resource(_))
    ) {
        return 0;
    }
    d.add_ref(resource)
}

/// Release one reference of a swapchain-owned present resource.
pub fn release_present_resource(state: &ServicesState, memory: &mut GuestMemory, resource: u64) {
    state
        .d3d12
        .lock()
        .expect("D3D12 state")
        .release(memory, resource);
}

use crate::runtime::ServiceContext;

/// Typed `services.txt` handler for `d3d12.dll!D3D12CreateDevice`.
pub(crate) fn d3d12_create_device(
    context: &mut ServiceContext<'_>,
    _adapter: u64,
    minimum_feature_level: u32,
    riid: u64,
    device: u64,
) -> Result<i32, ExitReason> {
    let result = (|| -> Result<u64, u64> {
        if device == 0 {
            return Err(E_POINTER);
        }
        put64(context.memory, device, 0)?;
        if !matches!(minimum_feature_level, 0xb000..=0xc100) {
            return Err(E_INVALIDARG);
        }
        let id = read_guid(context.memory, riid)?;
        const IID_IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
        if id != IID_DEVICE && id != IID_IUNKNOWN {
            return Err(DXGI_ERROR_NOT_FOUND);
        }
        let mut d = context.state.d3d12.lock().expect("D3D12 state");
        let created = d.create(
            context.memory,
            Iface::Device,
            Kind::Device(Device {
                debug: false,
                next_gpuva: 0x1_0000_0000,
                graphics_device: None,
            }),
        )?;
        put64(context.memory, device, created)?;
        Ok(S_OK)
    })();
    Ok(result.unwrap_or_else(|error| error) as i32)
}

/// Typed `services.txt` handler for `d3d12.dll!D3D12GetDebugInterface`.
pub(crate) fn d3d12_get_debug_interface(
    context: &mut ServiceContext<'_>,
    riid: u64,
    debug: u64,
) -> Result<i32, ExitReason> {
    let result = (|| -> Result<u64, u64> {
        if debug == 0 {
            return Err(E_POINTER);
        }
        put64(context.memory, debug, 0)?;
        let id = read_guid(context.memory, riid)?;
        if id != IID_DEBUG {
            return Err(E_NOINTERFACE);
        }
        let mut d = context.state.d3d12.lock().expect("D3D12 state");
        let created = d.create(context.memory, Iface::Debug, Kind::Debug)?;
        put64(context.memory, debug, created)?;
        Ok(S_OK)
    })();
    Ok(result.unwrap_or_else(|error| error) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imports::Win64Args;
    use crate::memory::MemoryPermissions;

    struct Guest {
        memory: GuestMemory,
        d3d12: D3d12,
        state: Arc<ServicesState>,
    }

    #[cfg(feature = "gpu-tests")]
    struct NativeMeshBackend {
        device: xenora_metal::NativeCompute,
        calls: std::sync::atomic::AtomicUsize,
        compute_calls: std::sync::atomic::AtomicUsize,
    }

    #[cfg(feature = "gpu-tests")]
    impl MeshExecutionBackend for NativeMeshBackend {
        // The gpu-tests harness delegates to the single production execution
        // engine in xenora-metal; no separate test-only implementation of the
        // native pipeline exists.
        fn render_mesh(
            &self,
            pipeline: &MeshPipeline,
            groups: [u32; 3],
            width: usize,
            height: usize,
            initial: &[u8],
            heaps: Option<&MeshHeapResources>,
        ) -> Result<Vec<u8>, String> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let heap_input;
            let heaps = match heaps {
                Some(heaps) => {
                    heap_input = xenora_metal::dxil_execution::BindlessHeapInput {
                        textures: &heaps.textures,
                        sampler_count: heaps.sampler_count,
                    };
                    Some(&heap_input)
                }
                None => None,
            };
            self.device
                .render_dxil_mesh_pipeline(
                    pipeline.amplification.as_ref(),
                    &pipeline.mesh,
                    &pipeline.pixel,
                    groups,
                    width,
                    height,
                    initial,
                    heaps,
                )
                .map_err(|error| error.to_string())
        }
    }

    #[cfg(feature = "gpu-tests")]
    impl ComputeExecutionBackend for NativeMeshBackend {
        // The gpu-tests harness delegates to the single production execution
        // engine in xenora-metal; the adapter only converts the loader's
        // acceleration-structure state into the engine's neutral scene input
        // and commits the engine's UAV outputs back into the bindings.
        fn execute_compute(
            &self,
            module: &xenora_dxil::dxil::Module,
            groups: [u32; 3],
            bindings: &mut xenora_dxil::interp::Bindings,
            ray_scene: Option<&ComputeRayScene>,
        ) -> Result<ComputeBackendOutcome, String> {
            use xenora_metal::dxil_execution::{ComputeExecution, RayInstanceInput, RaySceneInput};
            let instance_list = ray_scene.map(|scene| {
                scene
                    .instances
                    .iter()
                    .map(|instance| RayInstanceInput {
                        transform: instance.transform,
                        structure_index: instance.structure_index,
                        mask: instance.mask,
                    })
                    .collect::<Vec<_>>()
            });
            let scene_input = ray_scene
                .zip(instance_list.as_ref())
                .map(|(scene, instances)| RaySceneInput {
                    blas: &scene.blas,
                    instances,
                });
            let execution = self
                .device
                .execute_dxil_compute(module, groups, bindings, scene_input.as_ref())
                .map_err(|error| error.to_string())?;
            match execution {
                ComputeExecution::Executed(output) => {
                    for (slot, words) in output.iter().enumerate() {
                        if bindings.uav.len() <= slot {
                            bindings.uav.resize(slot + 1, Vec::new());
                        }
                        bindings.uav[slot] = words.clone();
                    }
                    self.compute_calls
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Ok(ComputeBackendOutcome::Executed)
                }
                ComputeExecution::Unsupported(_) => Ok(ComputeBackendOutcome::Unsupported),
            }
        }
    }

    fn winargs(values: &[u64]) -> (Win64Args, Vec<u64>) {
        // Register arguments 0..4, then stack arguments at rsp+0x28.
        let mut args = Win64Args {
            rcx: 0,
            rdx: 0,
            r8: 0,
            r9: 0,
            rsp: 0,
        };
        let mut stack = vec![0u64; 16];
        for (index, value) in values.iter().enumerate() {
            match index {
                0 => args.rcx = *value,
                1 => args.rdx = *value,
                2 => args.r8 = *value,
                3 => args.r9 = *value,
                n => stack[n - 4 + 5] = *value,
            }
        }
        (args, stack)
    }

    impl Guest {
        fn new() -> Self {
            let state = Arc::new(ServicesState::new(Arc::new(crate::services::SystemClock)));
            let mut d3d12 = D3d12::default();
            // The tests dispatch through invoke() rather than compiled guest
            // vtable jumps, so placeholder trampolines suffice to materialize
            // object identities.
            for interface in Iface::ALL {
                d3d12.vtables.insert(
                    *interface,
                    vec![0x1000; interface_methods(*interface).len()],
                );
            }
            let mut memory = GuestMemory::new();
            memory
                .map_region(0x7000, 0x6000, MemoryPermissions::READ_WRITE)
                .expect("scratch region");
            Self {
                memory,
                d3d12,
                state,
            }
        }

        fn call(&mut self, interface: Iface, method: &str, values: &[u64]) -> Result<u64, u64> {
            let (mut args, stack) = winargs(values);
            if values.len() > 4 {
                args.rsp = 0x7000;
                for (offset, value) in stack.iter().enumerate() {
                    self.memory
                        .write_u64(0x7000 + offset as u64 * 8, *value)
                        .map_err(|_| E_FAIL)?;
                }
            }
            let state = Arc::clone(&self.state);
            self.d3d12
                .invoke(&state, interface, method, &args, &mut self.memory)
        }

        fn create_device(&mut self) -> u64 {
            self.memory.write_bytes(0x9010, &IID_DEVICE).unwrap();
            // Map a guid location and argument registers via direct invoke of
            // the exported path is test-only; use the object create helper
            // through the same code path the export uses.
            self.d3d12
                .create(
                    &mut self.memory,
                    Iface::Device,
                    Kind::Device(Device {
                        debug: false,
                        next_gpuva: 0x1_0000_0000,
                        graphics_device: None,
                    }),
                )
                .expect("device")
        }

        fn committed_buffer(&mut self, device: u64, heap_type: u32, size: u64, state: u32) -> u64 {
            self.memory.write_u32(0xa000, heap_type).unwrap(); // heap props type
            // desc at 0xa040: dimension 0 (buffer), width, height 1
            self.memory.write_u32(0xa040, 0).unwrap();
            self.memory.write_u64(0xa048, size).unwrap();
            self.memory.write_u32(0xa050, 1).unwrap();
            self.call(
                Iface::Device,
                "CreateCommittedResource",
                &[device, 0xa000, 0, 0xa040, state as u64, 0, 0, 0xa100],
            )
            .expect("committed resource");
            self.memory.read_u64(0xa100).unwrap()
        }
    }

    #[test]
    fn compute_dispatch_and_copy_pipeline() {
        let mut guest = Guest::new();
        let device = guest.create_device();

        // Queue, allocator, list, fence.
        guest
            .call(
                Iface::Device,
                "CreateCommandQueue",
                &[device, 0x9200, 0, 0x9100],
            )
            .unwrap();
        let queue = guest.memory.read_u64(0x9100).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandAllocator",
                &[device, 0, 0, 0x9108],
            )
            .unwrap();
        let allocator = guest.memory.read_u64(0x9108).unwrap();
        guest
            .call(Iface::Device, "CreateFence", &[device, 0, 0, 0x9110])
            .unwrap();
        let fence = guest.memory.read_u64(0x9110).unwrap();

        // Resources: upload srv, default uav target written by copy for the
        // readback verification.
        let upload = guest.committed_buffer(device, HEAP_UPLOAD, 256, STATE_GENERIC_READ);
        let readback = guest.committed_buffer(device, HEAP_READBACK, 256, STATE_COPY_DEST);

        // Map the upload heap and write input words.
        guest
            .call(Iface::Resource, "Map", &[upload, 0, 0, 0x9200])
            .unwrap();
        let mapped = guest.memory.read_u64(0x9200).unwrap();
        for n in 0..8u64 {
            guest
                .memory
                .write_u32(mapped + n * 4, 100 + n as u32)
                .unwrap();
        }
        guest
            .call(Iface::Resource, "Unmap", &[upload, 0, 0])
            .unwrap();

        // Map on a DEFAULT heap must fail.
        let default_res = guest.committed_buffer(device, HEAP_DEFAULT, 256, STATE_COMMON);
        let bad = guest.call(Iface::Resource, "Map", &[default_res, 0, 0, 0x9208]);
        assert_eq!(bad, Err(E_INVALIDARG));

        // Command list: copy upload -> readback after correct barriers.
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9118],
            )
            .unwrap();
        let list = guest.memory.read_u64(0x9118).unwrap();
        // copy needs src GENERIC_READ (upload already is) and dst COPY_DEST.
        guest
            .call(
                Iface::CommandList,
                "CopyBufferRegion",
                &[list, readback, 0, upload, 0, 32],
            )
            .unwrap();
        guest.call(Iface::CommandList, "Close", &[list]).unwrap();
        // Execute through the queue: write the list pointer array.
        guest.memory.write_u64(0x9300, list).unwrap();
        guest
            .call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300])
            .unwrap();
        guest
            .call(Iface::Queue, "Signal", &[queue, fence, 7])
            .unwrap();
        assert_eq!(
            guest.call(Iface::Fence, "GetCompletedValue", &[fence]),
            Ok(7)
        );

        // Read back through Map and verify the copied words exactly.
        guest
            .call(Iface::Resource, "Map", &[readback, 0, 0, 0x9210])
            .unwrap();
        let back = guest.memory.read_u64(0x9210).unwrap();
        for n in 0..8u64 {
            assert_eq!(
                guest.memory.read_u32(back + n * 4).unwrap(),
                100 + n as u32,
                "word {n}"
            );
        }

        // Allocator reset succeeds after execution, fails while a list records.
        assert_eq!(
            guest.call(Iface::Allocator, "Reset", &[allocator]),
            Ok(S_OK)
        );
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9120],
            )
            .unwrap();
        let open_list = guest.memory.read_u64(0x9120).unwrap();
        assert_eq!(
            guest.call(Iface::Allocator, "Reset", &[allocator]),
            Err(E_FAIL)
        );
        guest
            .call(Iface::CommandList, "Close", &[open_list])
            .unwrap();
    }

    fn write_indirect_signature_fixture(
        guest: &mut Guest,
        descriptors: &[(u32, u32, u32, u32)],
        stride: u32,
    ) {
        for (index, words) in descriptors.iter().enumerate() {
            let base = 0xb200 + index as u64 * 16;
            for (word_index, value) in [words.0, words.1, words.2, words.3].iter().enumerate() {
                guest
                    .memory
                    .write_u32(base + word_index as u64 * 4, *value)
                    .unwrap();
            }
        }
        guest.memory.write_u32(0xb280, stride).unwrap();
        guest
            .memory
            .write_u32(0xb284, descriptors.len() as u32)
            .unwrap();
        guest.memory.write_u64(0xb288, 0xb200).unwrap();
        guest.memory.write_u32(0xb290, 0).unwrap();
        guest
            .memory
            .write_bytes(0xb298, &IID_COMMAND_SIGNATURE)
            .unwrap();
    }

    fn test_compute_root_signature() -> RootSignature {
        use crate::root_signature_codec::{Binding, Parameter};
        RootSignature {
            version: 1,
            flags: 0,
            parameters: vec![
                Parameter {
                    visibility: 0,
                    binding: Binding::Constants {
                        register: 0,
                        space: 0,
                        count: 4,
                    },
                },
                Parameter {
                    visibility: 0,
                    binding: Binding::Descriptor {
                        kind: 3,
                        register: 0,
                        space: 0,
                        flags: 0,
                    },
                },
                Parameter {
                    visibility: 0,
                    binding: Binding::Descriptor {
                        kind: 4,
                        register: 0,
                        space: 0,
                        flags: 0,
                    },
                },
            ],
        }
    }

    #[test]
    fn command_signature_validation_is_strict() {
        let mut guest = Guest::new();
        let device = guest.create_device();
        let root = guest
            .d3d12
            .create(
                &mut guest.memory,
                Iface::RootSig,
                Kind::RootSig(test_compute_root_signature()),
            )
            .unwrap();
        let good = [
            (5, 0, 0, 1), // constant root 0, offset 0, one word
            (7, 1, 0, 0), // SRV root 1
            (8, 2, 0, 0), // UAV root 2
            (2, 0, 0, 0), // dispatch, exactly last
        ];
        write_indirect_signature_fixture(&mut guest, &good, 32);
        let mut actual_iid = [0u8; 16];
        guest.memory.read_bytes(0xb298, &mut actual_iid).unwrap();
        assert_eq!(actual_iid, IID_COMMAND_SIGNATURE);
        assert_eq!(
            guest.call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, root, 0xb298, 0xb2c0],
            ),
            Ok(S_OK)
        );
        assert_ne!(guest.memory.read_u64(0xb2c0).unwrap(), 0);

        // A root-changing signature without its root signature is invalid.
        assert_eq!(
            guest.call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, 0, 0xb298, 0xb2c8],
            ),
            Err(E_INVALIDARG)
        );
        // The action must be the final argument.
        let not_last = [(2, 0, 0, 0), (7, 1, 0, 0)];
        write_indirect_signature_fixture(&mut guest, &not_last, 32);
        assert_eq!(
            guest.call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, root, 0xb298, 0xb2c8],
            ),
            Err(E_INVALIDARG)
        );
        // Root-changing entries must be sorted and compatible.
        let unsorted = [(8, 2, 0, 0), (7, 1, 0, 0), (2, 0, 0, 0)];
        write_indirect_signature_fixture(&mut guest, &unsorted, 32);
        assert_eq!(
            guest.call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, root, 0xb298, 0xb2c8],
            ),
            Err(E_INVALIDARG)
        );
        // The documented stride must cover the tightly packed payload.
        write_indirect_signature_fixture(&mut guest, &good, 28);
        assert_eq!(
            guest.call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, root, 0xb298, 0xb2c8],
            ),
            Err(E_INVALIDARG)
        );
        // At most one incrementing constant is admitted, and it cannot overlap
        // another root-constant range.
        let duplicate_incrementing = [(11, 0, 0, 0), (11, 0, 1, 0), (2, 0, 0, 0)];
        write_indirect_signature_fixture(&mut guest, &duplicate_incrementing, 32);
        assert_eq!(
            guest.call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, root, 0xb298, 0xb2c8],
            ),
            Err(E_INVALIDARG)
        );
        let overlapping_incrementing = [(5, 0, 0, 1), (11, 0, 0, 0), (2, 0, 0, 0)];
        write_indirect_signature_fixture(&mut guest, &overlapping_incrementing, 32);
        assert_eq!(
            guest.call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, root, 0xb298, 0xb2c8],
            ),
            Err(E_INVALIDARG)
        );
    }

    #[test]
    fn execute_indirect_dispatch_uses_count_constants_and_views() {
        let mut guest = Guest::new();
        let device = guest.create_device();
        guest
            .call(
                Iface::Device,
                "CreateCommandQueue",
                &[device, 0x9200, 0, 0x9100],
            )
            .unwrap();
        let queue = guest.memory.read_u64(0x9100).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandAllocator",
                &[device, 0, 0, 0x9108],
            )
            .unwrap();
        let allocator = guest.memory.read_u64(0x9108).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9118],
            )
            .unwrap();
        let list = guest.memory.read_u64(0x9118).unwrap();

        let root = guest
            .d3d12
            .create(
                &mut guest.memory,
                Iface::RootSig,
                Kind::RootSig(test_compute_root_signature()),
            )
            .unwrap();
        let shader = include_bytes!("../../../../fixtures/dxbc/compute.dxbc");
        guest.memory.write_bytes(0xb000, shader).unwrap();
        guest.memory.write_u64(0xba00, root).unwrap();
        guest.memory.write_u64(0xba08, 0xb000).unwrap();
        guest.memory.write_u64(0xba10, shader.len() as u64).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateComputePipelineState",
                &[device, 0xba00, 0, 0xba20],
            )
            .unwrap();
        let pso = guest.memory.read_u64(0xba20).unwrap();

        let input = guest.committed_buffer(device, HEAP_UPLOAD, 256, STATE_GENERIC_READ);
        let target = guest.committed_buffer(device, HEAP_DEFAULT, 256, STATE_UNORDERED_ACCESS);
        let indirect = guest.committed_buffer(device, HEAP_UPLOAD, 256, STATE_GENERIC_READ);
        let count = guest.committed_buffer(device, HEAP_UPLOAD, 16, STATE_GENERIC_READ);
        let mut input_bytes = Vec::new();
        for value in [10u32, 20, 30, 40] {
            input_bytes.extend_from_slice(&value.to_le_bytes());
        }
        guest
            .d3d12
            .write_resource_buffer(input, 0, &input_bytes)
            .unwrap();
        let input_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[input])
            .unwrap();
        let target_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[target])
            .unwrap();

        let descriptors = [(5, 0, 0, 1), (7, 1, 0, 0), (8, 2, 0, 0), (2, 0, 0, 0)];
        write_indirect_signature_fixture(&mut guest, &descriptors, 32);
        guest
            .call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, root, 0xb298, 0xb2c0],
            )
            .unwrap();
        let signature = guest.memory.read_u64(0xb2c0).unwrap();

        // Tightly packed record: one constant dword at 0, SRV GPUVA at 4,
        // UAV GPUVA at 12, then Dispatch(x=1,y=1,z=1) at 20.
        let mut record = Vec::new();
        record.extend_from_slice(&5u32.to_le_bytes());
        record.extend_from_slice(&input_va.to_le_bytes());
        record.extend_from_slice(&target_va.to_le_bytes());
        record.extend_from_slice(&1u32.to_le_bytes());
        record.extend_from_slice(&1u32.to_le_bytes());
        record.extend_from_slice(&1u32.to_le_bytes());
        guest
            .d3d12
            .write_resource_buffer(indirect, 0, &record)
            .unwrap();
        guest
            .d3d12
            .write_resource_buffer(count, 0, &1u32.to_le_bytes())
            .unwrap();

        guest
            .call(Iface::CommandList, "SetPipelineState", &[list, pso])
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "ExecuteIndirect",
                &[list, signature, 2, indirect, 0, count, 0],
            )
            .unwrap();
        guest.call(Iface::CommandList, "Close", &[list]).unwrap();
        guest.memory.write_u64(0x9300, list).unwrap();
        guest
            .call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300])
            .unwrap();

        let output = match &guest.d3d12.live(target).unwrap().kind {
            Kind::Resource(resource) => resource.bytes[..16].to_vec(),
            _ => panic!("target must remain a resource"),
        };
        let words: Vec<u32> = output
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect();
        assert_eq!(words, [149, 161, 169, 181]);
    }

    #[test]
    fn execute_indirect_incrementing_constant_counts_commands_and_resets() {
        let mut guest = Guest::new();
        let device = guest.create_device();
        guest
            .call(
                Iface::Device,
                "CreateCommandQueue",
                &[device, 0x9200, 0, 0x9100],
            )
            .unwrap();
        let queue = guest.memory.read_u64(0x9100).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandAllocator",
                &[device, 0, 0, 0x9108],
            )
            .unwrap();
        let allocator = guest.memory.read_u64(0x9108).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9118],
            )
            .unwrap();
        let list = guest.memory.read_u64(0x9118).unwrap();

        let root = guest
            .d3d12
            .create(
                &mut guest.memory,
                Iface::RootSig,
                Kind::RootSig(test_compute_root_signature()),
            )
            .unwrap();
        let shader = include_bytes!("../../../../fixtures/dxil/compute.dxil");
        guest.memory.write_bytes(0xb000, shader).unwrap();
        guest.memory.write_u64(0xba00, root).unwrap();
        guest.memory.write_u64(0xba08, 0xb000).unwrap();
        guest.memory.write_u64(0xba10, shader.len() as u64).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateComputePipelineState",
                &[device, 0xba00, 0, 0xba20],
            )
            .unwrap();
        let pso = guest.memory.read_u64(0xba20).unwrap();

        let input = guest.committed_buffer(device, HEAP_UPLOAD, 256, STATE_GENERIC_READ);
        let first = guest.committed_buffer(device, HEAP_DEFAULT, 128, STATE_UNORDERED_ACCESS);
        let second = guest.committed_buffer(device, HEAP_DEFAULT, 128, STATE_UNORDERED_ACCESS);
        let reset = guest.committed_buffer(device, HEAP_DEFAULT, 128, STATE_UNORDERED_ACCESS);
        let indirect = guest.committed_buffer(device, HEAP_UPLOAD, 128, STATE_GENERIC_READ);
        let count = guest.committed_buffer(device, HEAP_UPLOAD, 16, STATE_GENERIC_READ);
        let mut input_bytes = Vec::new();
        for value in [10u32, 20, 30, 40]
            .into_iter()
            .chain(std::iter::repeat_n(0, 31))
        {
            input_bytes.extend_from_slice(&value.to_le_bytes());
        }
        guest
            .d3d12
            .write_resource_buffer(input, 0, &input_bytes)
            .unwrap();
        let input_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[input])
            .unwrap();
        let first_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[first])
            .unwrap();
        let second_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[second])
            .unwrap();
        let reset_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[reset])
            .unwrap();

        // IncrementingConstant consumes no argument-buffer bytes. Each record
        // therefore contains SRV GPUVA, UAV GPUVA and the dispatch dimensions;
        // the stride has four bytes of padding after the 28-byte payload.
        let descriptors = [(11, 0, 0, 0), (7, 1, 0, 0), (8, 2, 0, 0), (2, 0, 0, 0)];
        write_indirect_signature_fixture(&mut guest, &descriptors, 32);
        guest
            .call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, root, 0xb298, 0xb2c0],
            )
            .unwrap();
        let signature = guest.memory.read_u64(0xb2c0).unwrap();
        for (record_index, target_va) in [first_va, second_va].iter().enumerate() {
            let mut record = Vec::new();
            record.extend_from_slice(&input_va.to_le_bytes());
            record.extend_from_slice(&target_va.to_le_bytes());
            for value in [1u32, 1, 1] {
                record.extend_from_slice(&value.to_le_bytes());
            }
            guest
                .d3d12
                .write_resource_buffer(indirect, record_index as u64 * 32, &record)
                .unwrap();
        }
        guest
            .d3d12
            .write_resource_buffer(count, 0, &2u32.to_le_bytes())
            .unwrap();

        guest
            .call(Iface::CommandList, "SetPipelineState", &[list, pso])
            .unwrap();
        // The initial value is deliberately nonzero: incrementing constants
        // still start at zero for each ExecuteIndirect invocation.
        guest
            .call(
                Iface::CommandList,
                "SetComputeRoot32BitConstant",
                &[list, 0, 99, 0],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "ExecuteIndirect",
                &[list, signature, 2, indirect, 0, count, 0],
            )
            .unwrap();
        // Rebind the root views reset by ExecuteIndirect, then dispatch once
        // more without writing constants. The incrementing constant must have
        // been reset to zero by the documented post-call state rules.
        guest
            .call(
                Iface::CommandList,
                "SetComputeRootShaderResourceView",
                &[list, 1, input_va],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "SetComputeRootUnorderedAccessView",
                &[list, 2, reset_va],
            )
            .unwrap();
        guest
            .call(Iface::CommandList, "Dispatch", &[list, 1, 1, 1])
            .unwrap();
        guest.call(Iface::CommandList, "Close", &[list]).unwrap();
        guest.memory.write_u64(0x9300, list).unwrap();
        guest
            .call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300])
            .unwrap();

        let words = |resource: u64, guest: &Guest| {
            let output = match &guest.d3d12.live(resource).unwrap().kind {
                Kind::Resource(resource) => resource.bytes[..16].to_vec(),
                _ => panic!("target must remain a resource"),
            };
            output
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| u32::from_le_bytes(*word))
                .collect::<Vec<_>>()
        };
        // The DXIL fixture reads four words per lane, adds the root-constant
        // bias, the wave sum 496, lane-zero mirrored value 31 and two loop
        // increments. Thus command constant zero produces 539 + 10*lane for
        // the first four lanes; command constant one adds one.
        assert_eq!(words(first, &guest), [539, 549, 559, 569]);
        assert_eq!(words(second, &guest), [540, 550, 560, 570]);
        assert_eq!(words(reset, &guest), [539, 549, 559, 569]);
    }

    #[test]
    fn dxil_compute_descriptor_tables_dispatch_exact_output() {
        let mut guest = Guest::new();
        let device = guest.create_device();
        guest
            .call(
                Iface::Device,
                "CreateCommandQueue",
                &[device, 0x9200, 0, 0x9100],
            )
            .unwrap();
        let queue = guest.memory.read_u64(0x9100).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandAllocator",
                &[device, 0, 0, 0x9108],
            )
            .unwrap();
        let allocator = guest.memory.read_u64(0x9108).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9118],
            )
            .unwrap();
        let list = guest.memory.read_u64(0x9118).unwrap();

        use crate::root_signature_codec::{Parameter, Range};
        let root = guest
            .d3d12
            .create(
                &mut guest.memory,
                Iface::RootSig,
                Kind::RootSig(RootSignature {
                    version: 1,
                    flags: 0,
                    parameters: vec![Parameter {
                        visibility: 0,
                        binding: Binding::Table(vec![
                            Range {
                                kind: 0, // SRV t0 at descriptor-table offset 0
                                count: 1,
                                register: 0,
                                space: 0,
                                flags: 0,
                                offset: 0,
                            },
                            Range {
                                kind: 1, // UAV u0 at descriptor-table offset 1
                                count: 1,
                                register: 0,
                                space: 0,
                                flags: 0,
                                offset: 1,
                            },
                            Range {
                                kind: 2, // CBV b0 at descriptor-table offset 2
                                count: 1,
                                register: 0,
                                space: 0,
                                flags: 0,
                                offset: 2,
                            },
                        ]),
                    }],
                }),
            )
            .unwrap();
        let shader = include_bytes!("../../../../fixtures/dxil/compute.dxil");
        guest.memory.write_bytes(0xb000, shader).unwrap();
        guest.memory.write_u64(0xba00, root).unwrap();
        guest.memory.write_u64(0xba08, 0xb000).unwrap();
        guest.memory.write_u64(0xba10, shader.len() as u64).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateComputePipelineState",
                &[device, 0xba00, 0, 0xba20],
            )
            .unwrap();
        let pso = guest.memory.read_u64(0xba20).unwrap();

        let input = guest.committed_buffer(device, HEAP_UPLOAD, 256, STATE_GENERIC_READ);
        let output = guest.committed_buffer(device, HEAP_DEFAULT, 128, STATE_UNORDERED_ACCESS);
        let constants = guest.committed_buffer(device, HEAP_UPLOAD, 256, STATE_GENERIC_READ);
        let mut input_bytes = Vec::new();
        for value in [10u32, 20, 30, 40]
            .into_iter()
            .chain(std::iter::repeat_n(0, 31))
        {
            input_bytes.extend_from_slice(&value.to_le_bytes());
        }
        guest
            .d3d12
            .write_resource_buffer(input, 0, &input_bytes)
            .unwrap();
        guest
            .d3d12
            .write_resource_buffer(constants, 0, &7u32.to_le_bytes())
            .unwrap();
        let constants_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[constants])
            .unwrap();

        // Shader-visible CBV/SRV/UAV heap with SRV, UAV and CBV in descriptors
        // 0, 1 and 2 exactly as declared by the three table ranges above.
        guest.memory.write_u32(0x9400, HEAP_CBV_SRV_UAV).unwrap();
        guest.memory.write_u32(0x9404, 3).unwrap();
        guest.memory.write_u32(0x9408, 1).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateDescriptorHeap",
                &[device, 0x9400, 0, 0x9410],
            )
            .unwrap();
        let heap = guest.memory.read_u64(0x9410).unwrap();
        let table = guest
            .call(Iface::Heap, "GetGPUDescriptorHandleForHeapStart", &[heap])
            .unwrap();
        guest
            .call(
                Iface::Device,
                "CreateShaderResourceView",
                &[device, input, 0, table],
            )
            .unwrap();
        guest
            .call(
                Iface::Device,
                "CreateUnorderedAccessView",
                &[device, output, 0, 0, table + 32],
            )
            .unwrap();
        guest.memory.write_u64(0x9440, constants_va).unwrap();
        guest.memory.write_u32(0x9448, 256).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateConstantBufferView",
                &[device, 0x9440, table + 64],
            )
            .unwrap();

        guest
            .call(Iface::CommandList, "SetPipelineState", &[list, pso])
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "SetComputeRootDescriptorTable",
                &[list, 0, table],
            )
            .unwrap();
        guest
            .call(Iface::CommandList, "Dispatch", &[list, 1, 1, 1])
            .unwrap();
        guest.call(Iface::CommandList, "Close", &[list]).unwrap();
        guest.memory.write_u64(0x9300, list).unwrap();
        guest
            .call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300])
            .unwrap();

        let bytes = match &guest.d3d12.live(output).unwrap().kind {
            Kind::Resource(resource) => resource.bytes[..16].to_vec(),
            _ => panic!("output must remain a resource"),
        };
        let words = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect::<Vec<_>>();
        // input lane + CBV bias 7 + wave sum 496 + mirrored lane value 31
        // + two loop increments.
        assert_eq!(words, [546, 556, 566, 576]);
    }

    fn committed_texture_rgba8(
        guest: &mut Guest,
        device: u64,
        width: u64,
        height: u32,
        state: u32,
    ) -> u64 {
        guest.memory.write_u32(0xa000, HEAP_DEFAULT).unwrap();
        guest.memory.write_u32(0xa040, 2).unwrap();
        guest.memory.write_u64(0xa048, width).unwrap();
        guest.memory.write_u32(0xa050, height).unwrap();
        guest.memory.write_u16(0xa054, 1).unwrap();
        guest.memory.write_u16(0xa056, 1).unwrap();
        guest.memory.write_u32(0xa058, 28).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommittedResource",
                &[device, 0xa000, 0, 0xa040, state as u64, 0, 0, 0xa100],
            )
            .expect("committed texture");
        guest.memory.read_u64(0xa100).unwrap()
    }

    fn write_mesh_pipeline_stream(guest: &mut Guest, root: u64) {
        write_mesh_pipeline_stream_modules(
            guest,
            root,
            include_bytes!("../../../../fixtures/dxil/amplification.dxil"),
            include_bytes!("../../../../fixtures/dxil/mesh.dxil"),
            include_bytes!("../../../../fixtures/dxil/mesh-pixel.dxil"),
        );
    }

    fn write_mesh_pipeline_stream_modules(
        guest: &mut Guest,
        root: u64,
        amplification: &[u8],
        mesh: &[u8],
        pixel: &[u8],
    ) {
        guest.memory.write_bytes(0x7400, amplification).unwrap();
        guest.memory.write_bytes(0x7800, mesh).unwrap();
        guest.memory.write_bytes(0x8200, pixel).unwrap();
        let stream = 0xc000u64;
        let mut write = |offset: u64, value: u64, bytes: usize| match bytes {
            4 => guest
                .memory
                .write_u32(stream + offset, value as u32)
                .unwrap(),
            8 => guest.memory.write_u64(stream + offset, value).unwrap(),
            _ => unreachable!(),
        };
        // Root signature subobject, stride 16.
        write(0, pipeline_stream::TYPE_ROOT_SIGNATURE as u64, 4);
        write(8, root, 8);
        // Shader-bytecode subobjects, each stride 24.
        for (offset, kind, pointer, length) in [
            (16, pipeline_stream::TYPE_AS, 0x7400, amplification.len()),
            (40, pipeline_stream::TYPE_MS, 0x7800, mesh.len()),
            (64, pipeline_stream::TYPE_PS, 0x8200, pixel.len()),
        ] {
            write(offset, kind as u64, 4);
            write(offset + 8, pointer, 8);
            write(offset + 16, length as u64, 8);
        }
        // RT format array, stride 48: payload starts at +8; count is at +40.
        write(88, pipeline_stream::TYPE_RENDER_TARGET_FORMATS as u64, 4);
        write(96, 28, 4);
        write(128, 1, 4);
        // D3D12_PIPELINE_STATE_STREAM_DESC.
        guest.memory.write_u64(0x9a00, 136).unwrap();
        guest.memory.write_u64(0x9a08, stream).unwrap();
        guest.memory.write_bytes(0x9a10, &IID_PSO).unwrap();
    }

    #[test]
    fn pipeline_stream_bindless_mesh_pipeline_dispatches_and_rasterizes() {
        let mut guest = Guest::new();
        #[cfg(feature = "gpu-tests")]
        let native_backend = Arc::new(NativeMeshBackend {
            device: xenora_metal::NativeCompute::new().expect("native Metal device"),
            calls: std::sync::atomic::AtomicUsize::new(0),
            compute_calls: std::sync::atomic::AtomicUsize::new(0),
        });
        #[cfg(feature = "gpu-tests")]
        {
            guest.d3d12.mesh_backend = Some(native_backend.clone());
        }
        let device = guest.create_device();
        guest
            .call(
                Iface::Device,
                "CreateCommandQueue",
                &[device, 0x9200, 0, 0x9100],
            )
            .unwrap();
        let queue = guest.memory.read_u64(0x9100).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandAllocator",
                &[device, 0, 0, 0x9108],
            )
            .unwrap();
        let allocator = guest.memory.read_u64(0x9108).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9118],
            )
            .unwrap();
        let list = guest.memory.read_u64(0x9118).unwrap();
        guest
            .memory
            .write_bytes(0x9520, &IID_COMMAND_LIST6)
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "QueryInterface",
                &[list, 0x9520, 0x9530],
            )
            .unwrap();
        let list6 = guest.memory.read_u64(0x9530).unwrap();

        let root = guest
            .d3d12
            .create(
                &mut guest.memory,
                Iface::RootSig,
                Kind::RootSig(RootSignature {
                    version: 1,
                    flags: 0,
                    parameters: Vec::new(),
                }),
            )
            .unwrap();
        write_mesh_pipeline_stream_modules(
            &mut guest,
            root,
            include_bytes!("../../../../fixtures/dxil/amplification-select.dxil"),
            include_bytes!("../../../../fixtures/dxil/mesh-payload-select.dxil"),
            include_bytes!("../../../../fixtures/dxil/bindless-pixel.dxil"),
        );
        guest.memory.write_bytes(0x9500, &IID_DEVICE5).unwrap();
        guest
            .call(Iface::Device, "QueryInterface", &[device, 0x9500, 0x9510])
            .unwrap();
        let device5 = guest.memory.read_u64(0x9510).unwrap();
        guest
            .call(
                Iface::Device5,
                "CreatePipelineState",
                &[device5, 0x9a00, 0x9a10, 0x9a20],
            )
            .unwrap();
        let pso = guest.memory.read_u64(0x9a20).unwrap();

        let target = committed_texture_rgba8(&mut guest, device, 8, 8, STATE_RENDER_TARGET);
        guest.memory.write_u32(0x9400, HEAP_RTV).unwrap();
        guest.memory.write_u32(0x9404, 1).unwrap();
        guest.memory.write_u32(0x9408, 0).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateDescriptorHeap",
                &[device, 0x9400, 0, 0x9410],
            )
            .unwrap();
        let rtv_heap = guest.memory.read_u64(0x9410).unwrap();
        let rtv = guest
            .call(
                Iface::Heap,
                "GetCPUDescriptorHandleForHeapStart",
                &[rtv_heap],
            )
            .unwrap();
        guest
            .call(
                Iface::Device,
                "CreateRenderTargetView",
                &[device, target, 0, rtv],
            )
            .unwrap();
        guest.memory.write_u64(0x9420, rtv).unwrap();

        let red = committed_texture_rgba8(&mut guest, device, 1, 1, STATE_GENERIC_READ);
        let blue = committed_texture_rgba8(&mut guest, device, 1, 1, STATE_GENERIC_READ);
        for (texture, rgba) in [(red, [255, 0, 0, 255]), (blue, [0, 0, 255, 255])] {
            let Kind::Resource(resource) = &mut guest
                .d3d12
                .live_mut(texture)
                .expect("texture resource")
                .kind
            else {
                panic!("texture must remain a resource");
            };
            resource.bytes.copy_from_slice(&rgba);
        }

        // Shader-visible heap: two contiguous RGBA8 texture SRVs.
        guest.memory.write_u32(0x9440, HEAP_CBV_SRV_UAV).unwrap();
        guest.memory.write_u32(0x9444, 2).unwrap();
        guest.memory.write_u32(0x9448, 1).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateDescriptorHeap",
                &[device, 0x9440, 0, 0x9450],
            )
            .unwrap();
        let resource_heap = guest.memory.read_u64(0x9450).unwrap();
        let table = guest
            .call(
                Iface::Heap,
                "GetGPUDescriptorHandleForHeapStart",
                &[resource_heap],
            )
            .unwrap();
        for (index, texture) in [red, blue].into_iter().enumerate() {
            guest
                .call(
                    Iface::Device,
                    "CreateShaderResourceView",
                    &[device, texture, 0, table + index as u64 * 32],
                )
                .unwrap();
        }

        // Shader-visible sampler heap: one bounded nearest/clamp sampler.
        guest.memory.write_u32(0x9460, HEAP_SAMPLER).unwrap();
        guest.memory.write_u32(0x9464, 1).unwrap();
        guest.memory.write_u32(0x9468, 1).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateDescriptorHeap",
                &[device, 0x9460, 0, 0x9470],
            )
            .unwrap();
        let sampler_heap = guest.memory.read_u64(0x9470).unwrap();
        let sampler_handle = guest
            .call(
                Iface::Heap,
                "GetCPUDescriptorHandleForHeapStart",
                &[sampler_heap],
            )
            .unwrap();
        guest.memory.write_u32(0x9480, 0).unwrap(); // FILTER_MIN_MAG_MIP_POINT
        guest.memory.write_u32(0x9484, 3).unwrap(); // CLAMP
        guest.memory.write_u32(0x9488, 3).unwrap();
        guest.memory.write_u32(0x948c, 3).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateSampler",
                &[device, 0x9480, sampler_handle],
            )
            .unwrap();

        guest
            .call(Iface::CommandList6, "SetPipelineState", &[list6, pso])
            .unwrap();
        guest
            .call(
                Iface::CommandList6,
                "OMSetRenderTargets",
                &[list6, 1, 0x9420, 0, 0],
            )
            .unwrap();
        guest.memory.write_u64(0x9490, resource_heap).unwrap();
        guest.memory.write_u64(0x9498, sampler_heap).unwrap();
        guest
            .call(
                Iface::CommandList6,
                "SetDescriptorHeaps",
                &[list6, 2, 0x9490],
            )
            .unwrap();
        guest
            .call(Iface::CommandList6, "DispatchMesh", &[list6, 3, 1, 1])
            .unwrap();
        guest.call(Iface::CommandList6, "Close", &[list6]).unwrap();
        guest.memory.write_u64(0x9300, list6).unwrap();
        guest
            .call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300])
            .unwrap();

        #[cfg(feature = "gpu-tests")]
        assert_eq!(
            native_backend
                .calls
                .load(std::sync::atomic::Ordering::SeqCst),
            1,
            "gpu-tests build must execute through the injected native mesh backend"
        );
        let image = match &guest.d3d12.live(target).unwrap().kind {
            Kind::Resource(resource) => resource.bytes.clone(),
            _ => panic!("target must remain a resource"),
        };
        let inside = |point: [f64; 2], triangle: [[f64; 2]; 3]| {
            let edge = |a: [f64; 2], b: [f64; 2]| {
                (b[0] - a[0]) * (point[1] - a[1]) - (b[1] - a[1]) * (point[0] - a[0])
            };
            let edges = [
                edge(triangle[0], triangle[1]),
                edge(triangle[1], triangle[2]),
                edge(triangle[2], triangle[0]),
            ];
            edges.iter().all(|value| *value >= 0.0) || edges.iter().all(|value| *value <= 0.0)
        };
        // NDC positions in mesh-payload-select mapped to the 8x8 viewport.
        let left = [[0.4, 6.8], [1.8, 1.2], [3.2, 6.8]];
        let right = [[4.8, 6.8], [6.2, 1.2], [7.6, 6.8]];
        let mut covered = 0usize;
        for y in 0..8usize {
            for x in 0..8usize {
                let point = [x as f64 + 0.5, y as f64 + 0.5];
                let offset = (y * 8 + x) * 4;
                if inside(point, left) || inside(point, right) {
                    covered += 1;
                    let expected = if x < 4 {
                        [255, 0, 0, 255]
                    } else {
                        [0, 0, 255, 255]
                    };
                    assert_eq!(&image[offset..offset + 4], &expected, "pixel {x},{y}");
                } else {
                    assert_eq!(&image[offset..offset + 4], &[0, 0, 0, 0], "pixel {x},{y}");
                }
            }
        }
        assert_eq!(covered, 18);
    }

    #[cfg(feature = "gpu-tests")]
    #[test]
    fn pe32_mesh_indirect_guest_uses_native_bindless_mesh_backend() {
        use crate::startup::{
            StartupLayout, run_synthetic_startup_interpreted_scheduled,
            run_synthetic_startup_scheduled,
        };
        use crate::{ExitReason, ImportRegistry};

        const GUEST: &[u8] =
            include_bytes!("../../../../fixtures/pe/d3d12-mesh-indirect/witness.exe");
        for use_dbt in [false, true] {
            let state = Arc::new(ServicesState::new(Arc::new(
                crate::services::MockClock::new(0),
            )));
            let backend = Arc::new(NativeMeshBackend {
                device: xenora_metal::NativeCompute::new().expect("native Metal device"),
                calls: std::sync::atomic::AtomicUsize::new(0),
                compute_calls: std::sync::atomic::AtomicUsize::new(0),
            });
            {
                let mut d3d12 = state.d3d12.lock().expect("D3D12 state");
                d3d12.mesh_backend = Some(backend.clone());
                d3d12.compute_backend = Some(backend.clone());
            }
            let mut imports = ImportRegistry::new();
            crate::services::register_standard_services(&mut imports, Arc::clone(&state));
            let layout = StartupLayout {
                image_base: 0x1_4000_0000,
                stack_top: 0x2_0001_0000,
                tls_base: 0x3_0000_0000,
            };
            let outcome = if use_dbt {
                run_synthetic_startup_scheduled(
                    GUEST,
                    layout,
                    imports,
                    Arc::clone(&state),
                    8_000_000,
                    64,
                    |_| {},
                )
            } else {
                run_synthetic_startup_interpreted_scheduled(
                    GUEST,
                    layout,
                    imports,
                    Arc::clone(&state),
                    8_000_000,
                    64,
                    |_| {},
                )
            }
            .expect("start D3D12 mesh-indirect guest");
            assert_eq!(
                outcome.execution.exit_reason,
                ExitReason::ProcessExit(66),
                "witness must reach final verification with the native mesh backend"
            );
            assert_eq!(state.exit_status(), Some(66));
            // One positive ExecuteIndirect dispatch and one direct DispatchMesh render;
            // the zero-count indirect call must not reach the backend.
            assert_eq!(backend.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
            // The indirect-argument pass and all three bounded RayQuery dispatches
            // use native compute. Other profiles would explicitly defer to CPU.
            assert_eq!(
                backend
                    .compute_calls
                    .load(std::sync::atomic::Ordering::SeqCst),
                4
            );
        }
    }

    #[test]
    fn versioned_interface_layouts_match_public_d3d12_vtables() {
        assert_eq!(interface_methods(Iface::Device5).len(), 65);
        assert_eq!(interface_methods(Iface::Device6).len(), 66);
        assert_eq!(interface_methods(Iface::Device7).len(), 68);
        assert_eq!(interface_methods(Iface::Device5)[47], "CreatePipelineState");
        assert_eq!(
            interface_methods(Iface::Device5)[63],
            "GetRaytracingAccelerationStructurePrebuildInfo"
        );
        assert_eq!(
            interface_methods(Iface::Device6)[65],
            "SetBackgroundProcessingMode"
        );
        assert_eq!(interface_methods(Iface::Device7)[66], "AddToStateObject");
        assert_eq!(interface_methods(Iface::CommandList4).len(), 77);
        assert_eq!(interface_methods(Iface::CommandList5).len(), 79);
        assert_eq!(interface_methods(Iface::CommandList6).len(), 80);
        assert_eq!(
            interface_methods(Iface::CommandList4)[72],
            "BuildRaytracingAccelerationStructure"
        );
        assert_eq!(interface_methods(Iface::CommandList4)[76], "DispatchRays");
        assert_eq!(interface_methods(Iface::CommandList6)[79], "DispatchMesh");
    }

    #[test]
    fn raytracing_prebuild_info_is_deterministic_and_validated() {
        let mut guest = Guest::new();
        let device = guest.create_device();
        guest.memory.write_bytes(0x9600, &IID_DEVICE5).unwrap();
        guest
            .call(Iface::Device, "QueryInterface", &[device, 0x9600, 0x9610])
            .unwrap();
        let device5 = guest.memory.read_u64(0x9610).unwrap();
        let vertices = guest.committed_buffer(device, HEAP_UPLOAD, 96, STATE_GENERIC_READ);
        let vertex_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[vertices])
            .unwrap();
        // One triangle geometry at 0x9700. The x64 geometry desc is 56 bytes;
        // triangle fields start at +8 after type/flags.
        guest.memory.write_u32(0x9700, 0).unwrap();
        guest.memory.write_u32(0x9704, 1).unwrap();
        guest.memory.write_u32(0x971c, 3).unwrap();
        guest.memory.write_u64(0x9728, vertex_va).unwrap();
        guest.memory.write_u64(0x9730, 12).unwrap();
        // Bottom-level inputs: type 1, ALLOW_UPDATE, one inline array desc.
        guest.memory.write_u32(0x9780, 1).unwrap();
        guest.memory.write_u32(0x9784, 1).unwrap();
        guest.memory.write_u32(0x9788, 1).unwrap();
        guest.memory.write_u32(0x978c, 0).unwrap();
        guest.memory.write_u64(0x9790, 0x9700).unwrap();
        guest
            .call(
                Iface::Device5,
                "GetRaytracingAccelerationStructurePrebuildInfo",
                &[device5, 0x9780, 0x9800],
            )
            .unwrap();
        assert_eq!(guest.memory.read_u64(0x9800).unwrap(), 256);
        assert_eq!(guest.memory.read_u64(0x9808).unwrap(), 512);
        assert_eq!(guest.memory.read_u64(0x9810).unwrap(), 512);

        // An unknown geometry type is explicit rather than silently sized.
        guest.memory.write_u32(0x9700, 7).unwrap();
        assert_eq!(
            guest.call(
                Iface::Device5,
                "GetRaytracingAccelerationStructurePrebuildInfo",
                &[device5, 0x9780, 0x9800],
            ),
            Err(E_NOTIMPL)
        );
    }

    #[test]
    fn pipeline_stream_mesh_pipeline_dispatches_and_rasterizes() {
        let mut guest = Guest::new();
        #[cfg(feature = "gpu-tests")]
        {
            guest.d3d12.mesh_backend = Some(Arc::new(NativeMeshBackend {
                device: xenora_metal::NativeCompute::new().expect("native Metal device"),
                calls: std::sync::atomic::AtomicUsize::new(0),
                compute_calls: std::sync::atomic::AtomicUsize::new(0),
            }));
        }
        let device = guest.create_device();
        guest.memory.write_bytes(0x9500, &IID_DEVICE5).unwrap();
        guest
            .call(Iface::Device, "QueryInterface", &[device, 0x9500, 0x9510])
            .unwrap();
        let device5 = guest.memory.read_u64(0x9510).unwrap();
        assert_ne!(device5, device);
        guest
            .call(
                Iface::Device,
                "CreateCommandQueue",
                &[device, 0x9200, 0, 0x9100],
            )
            .unwrap();
        let queue = guest.memory.read_u64(0x9100).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandAllocator",
                &[device, 0, 0, 0x9108],
            )
            .unwrap();
        let allocator = guest.memory.read_u64(0x9108).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9118],
            )
            .unwrap();
        let list = guest.memory.read_u64(0x9118).unwrap();

        guest
            .memory
            .write_bytes(0x9520, &IID_COMMAND_LIST6)
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "QueryInterface",
                &[list, 0x9520, 0x9530],
            )
            .unwrap();
        let list6 = guest.memory.read_u64(0x9530).unwrap();
        assert_ne!(list6, list);

        let root = guest
            .d3d12
            .create(
                &mut guest.memory,
                Iface::RootSig,
                Kind::RootSig(RootSignature {
                    version: 1,
                    flags: 0,
                    parameters: Vec::new(),
                }),
            )
            .unwrap();
        write_mesh_pipeline_stream(&mut guest, root);
        guest
            .call(
                Iface::Device5,
                "CreatePipelineState",
                &[device5, 0x9a00, 0x9a10, 0x9a20],
            )
            .unwrap();
        let pso = guest.memory.read_u64(0x9a20).unwrap();
        assert_ne!(pso, 0);

        let target = committed_texture_rgba8(&mut guest, device, 8, 8, STATE_RENDER_TARGET);
        guest.memory.write_u32(0x9400, HEAP_RTV).unwrap();
        guest.memory.write_u32(0x9404, 1).unwrap();
        guest.memory.write_u32(0x9408, 0).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateDescriptorHeap",
                &[device, 0x9400, 0, 0x9410],
            )
            .unwrap();
        let heap = guest.memory.read_u64(0x9410).unwrap();
        let handle = guest
            .call(Iface::Heap, "GetCPUDescriptorHandleForHeapStart", &[heap])
            .unwrap();
        guest
            .call(
                Iface::Device,
                "CreateRenderTargetView",
                &[device, target, 0, handle],
            )
            .unwrap();
        guest.memory.write_u64(0x9420, handle).unwrap();

        guest
            .call(Iface::CommandList6, "SetPipelineState", &[list6, pso])
            .unwrap();
        guest
            .call(
                Iface::CommandList6,
                "OMSetRenderTargets",
                &[list6, 1, 0x9420, 0, 0],
            )
            .unwrap();
        guest
            .call(Iface::CommandList6, "DispatchMesh", &[list6, 1, 1, 1])
            .unwrap();
        guest.call(Iface::CommandList6, "Close", &[list6]).unwrap();
        guest.memory.write_u64(0x9300, list6).unwrap();
        guest
            .call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300])
            .unwrap();

        let image = match &guest.d3d12.live(target).unwrap().kind {
            Kind::Resource(resource) => resource.bytes.clone(),
            _ => panic!("target must remain a resource"),
        };
        // Same analytic triangle oracle as the independent DXIL CPU witness:
        // screen points (1,7), (4,1), (7,7), grayscale shades .25/.5/.75.
        let screen = [(1.0f64, 7.0f64), (4.0, 1.0), (7.0, 7.0)];
        let shade = [0.25f64, 0.5, 0.75];
        let area = (screen[1].0 - screen[0].0) * (screen[2].1 - screen[0].1)
            - (screen[1].1 - screen[0].1) * (screen[2].0 - screen[0].0);
        let mut covered = 0usize;
        for y in 0..8usize {
            for x in 0..8usize {
                let p = [x as f64 + 0.5, y as f64 + 0.5];
                let e0 = (screen[2].0 - screen[1].0) * (p[1] - screen[1].1)
                    - (screen[2].1 - screen[1].1) * (p[0] - screen[1].0);
                let e1 = (screen[0].0 - screen[2].0) * (p[1] - screen[2].1)
                    - (screen[0].1 - screen[2].1) * (p[0] - screen[2].0);
                let e2 = (screen[1].0 - screen[0].0) * (p[1] - screen[0].1)
                    - (screen[1].1 - screen[0].1) * (p[0] - screen[0].0);
                let offset = (y * 8 + x) * 4;
                if [e0, e1, e2].iter().all(|e| *e >= 0.0) {
                    covered += 1;
                    let value = (e0 / area).mul_add(
                        shade[0],
                        (e1 / area).mul_add(shade[1], e2 / area * shade[2]),
                    );
                    let byte = (value.clamp(0.0, 1.0) * 255.0).round_ties_even() as u8;
                    assert_eq!(&image[offset..offset + 4], &[byte, byte, byte, 255]);
                } else {
                    assert_eq!(&image[offset..offset + 4], &[0, 0, 0, 0]);
                }
            }
        }
        assert!(covered > 0);
    }

    #[test]
    fn create_root_signature_preserves_directly_indexed_heap_flags() {
        let mut guest = Guest::new();
        let device = guest.create_device();
        let root = RootSignature {
            version: 2,
            flags: 0xc00,
            parameters: Vec::new(),
        };
        let bytes = root.encode_rts0().unwrap();
        guest.memory.write_bytes(0xcf00, &bytes).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateRootSignature",
                &[device, 0, 0xcf00, bytes.len() as u64, 0, 0xcf80],
            )
            .unwrap();
        let address = guest.memory.read_u64(0xcf80).unwrap();
        let object = guest.d3d12.live(address).unwrap();
        let Kind::RootSig(created) = &object.kind else {
            panic!("created object must be a root signature");
        };
        assert_eq!(created, &root);
    }

    fn write_solid_graphics_pipeline(guest: &mut Guest, device: u64) -> u64 {
        let root = guest
            .d3d12
            .create(
                &mut guest.memory,
                Iface::RootSig,
                Kind::RootSig(RootSignature {
                    version: 1,
                    flags: 0,
                    parameters: vec![crate::root_signature_codec::Parameter {
                        visibility: 0,
                        binding: crate::root_signature_codec::Binding::Constants {
                            register: 0,
                            space: 0,
                            count: 8,
                        },
                    }],
                }),
            )
            .unwrap();
        let vs = include_bytes!("../../../../fixtures/dxbc/vertex.dxbc");
        let ps = include_bytes!("../../../../fixtures/dxbc/pixel-solid.dxbc");
        guest.memory.write_bytes(0xc000, vs).unwrap();
        guest.memory.write_bytes(0xc400, ps).unwrap();
        guest.memory.write_bytes(0xc800, b"POSITION\0").unwrap();
        guest.memory.write_u64(0xc810, 0xc800).unwrap();
        guest.memory.write_u32(0xc818, 0).unwrap();
        guest.memory.write_u32(0xc81c, 6).unwrap();
        guest.memory.write_u32(0xc820, 0).unwrap();
        guest.memory.write_u32(0xc824, 0).unwrap();
        guest.memory.write_u64(0xc900, root).unwrap();
        guest.memory.write_u64(0xc908, 0xc000).unwrap();
        guest.memory.write_u64(0xc910, vs.len() as u64).unwrap();
        guest.memory.write_u64(0xc918, 0xc400).unwrap();
        guest.memory.write_u64(0xc920, ps.len() as u64).unwrap();
        guest.memory.write_u8(0xc900 + 164, 0x0f).unwrap();
        guest.memory.write_u32(0xc900 + 456, 1).unwrap();
        guest.memory.write_u32(0xc900 + 496, 0).unwrap();
        guest.memory.write_u64(0xc900 + 552, 0xc810).unwrap();
        guest.memory.write_u32(0xc900 + 560, 1).unwrap();
        guest.memory.write_u32(0xc900 + 572, 3).unwrap();
        guest.memory.write_u32(0xc900 + 576, 1).unwrap();
        guest.memory.write_u32(0xc900 + 580, 28).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateGraphicsPipelineState",
                &[device, 0xc900, 0, 0xc980],
            )
            .unwrap();
        guest.memory.read_u64(0xc980).unwrap()
    }

    fn rgba8_render_target(guest: &mut Guest, device: u64, width: u64, height: u32) -> (u64, u64) {
        let target = committed_texture_rgba8(guest, device, width, height, STATE_RENDER_TARGET);
        guest.memory.write_u32(0x9400, HEAP_RTV).unwrap();
        guest.memory.write_u32(0x9404, 1).unwrap();
        guest.memory.write_u32(0x9408, 0).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateDescriptorHeap",
                &[device, 0x9400, 0, 0x9410],
            )
            .unwrap();
        let heap = guest.memory.read_u64(0x9410).unwrap();
        let handle = guest
            .call(Iface::Heap, "GetCPUDescriptorHandleForHeapStart", &[heap])
            .unwrap();
        guest
            .call(
                Iface::Device,
                "CreateRenderTargetView",
                &[device, target, 0, handle],
            )
            .unwrap();
        (target, handle)
    }

    #[test]
    fn execute_indirect_indexed_draw_rasterizes_solid_triangle() {
        let mut guest = Guest::new();
        let device = guest.create_device();
        guest
            .call(
                Iface::Device,
                "CreateCommandQueue",
                &[device, 0x9200, 0, 0x9100],
            )
            .unwrap();
        let queue = guest.memory.read_u64(0x9100).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandAllocator",
                &[device, 0, 0, 0x9108],
            )
            .unwrap();
        let allocator = guest.memory.read_u64(0x9108).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9118],
            )
            .unwrap();
        let list = guest.memory.read_u64(0x9118).unwrap();
        let pso = write_solid_graphics_pipeline(&mut guest, device);
        let (target, handle) = rgba8_render_target(&mut guest, device, 4, 4);
        guest.memory.write_u64(0x9420, handle).unwrap();
        let (second_target, second_handle) = rgba8_render_target(&mut guest, device, 4, 4);
        guest.memory.write_u64(0x9430, second_handle).unwrap();

        let vertices = guest.committed_buffer(device, HEAP_UPLOAD, 64, STATE_GENERIC_READ);
        let vertex_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[vertices])
            .unwrap();
        let mut vertex_bytes = Vec::new();
        for value in [-0.8f32, -0.8, 0.0, 0.8, -0.8, 0.0, 0.0, 0.8, 0.0] {
            vertex_bytes.extend_from_slice(&value.to_le_bytes());
        }
        guest
            .d3d12
            .write_resource_buffer(vertices, 0, &vertex_bytes)
            .unwrap();
        let indices = guest.committed_buffer(device, HEAP_UPLOAD, 16, STATE_GENERIC_READ);
        let index_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[indices])
            .unwrap();
        guest
            .d3d12
            .write_resource_buffer(indices, 0, &[2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0])
            .unwrap();
        // Initial index-buffer view: location, byte size, R32_UINT format.
        guest.memory.write_u64(0xcb00, index_va).unwrap();
        guest.memory.write_u32(0xcb08, 12).unwrap();
        guest.memory.write_u32(0xcb0c, 42).unwrap();
        // IA vertex buffer view: location, byte size, stride.
        guest.memory.write_u64(0xcb20, vertex_va).unwrap();
        guest.memory.write_u32(0xcb28, 36).unwrap();
        guest.memory.write_u32(0xcb2c, 12).unwrap();
        // Viewport 4x4.
        for (offset, value) in [
            (0, 0.0f32),
            (4, 0.0),
            (8, 4.0),
            (12, 4.0),
            (16, 0.0),
            (20, 1.0),
        ] {
            guest
                .memory
                .write_u32(0xcb40 + offset, value.to_bits())
                .unwrap();
        }

        write_indirect_signature_fixture(&mut guest, &[(4, 0, 0, 0), (1, 0, 0, 0)], 36);
        guest
            .call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, 0, 0xb298, 0xb2c0],
            )
            .unwrap();
        let signature = guest.memory.read_u64(0xb2c0).unwrap();
        let arguments = guest.committed_buffer(device, HEAP_UPLOAD, 64, STATE_GENERIC_READ);
        // Public indirect INDEX_BUFFER_VIEW payload: GPUVA, byte size and
        // format, followed by the five DrawIndexed action words.
        let mut record = Vec::new();
        record.extend_from_slice(&index_va.to_le_bytes());
        record.extend_from_slice(&12u32.to_le_bytes());
        record.extend_from_slice(&42u32.to_le_bytes());
        for value in [3u32, 1, 0, 0, 0] {
            record.extend_from_slice(&value.to_le_bytes());
        }
        guest
            .d3d12
            .write_resource_buffer(arguments, 0, &record)
            .unwrap();

        // A separate non-indexed signature exercises the complete indirect
        // VERTEX_BUFFER_VIEW payload: GPUVA, byte size and stride.
        write_indirect_signature_fixture(&mut guest, &[(3, 0, 0, 0), (0, 0, 0, 0)], 32);
        guest
            .call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, 0, 0xb298, 0xb2c8],
            )
            .unwrap();
        let draw_signature = guest.memory.read_u64(0xb2c8).unwrap();
        let draw_arguments = guest.committed_buffer(device, HEAP_UPLOAD, 32, STATE_GENERIC_READ);
        let mut draw_record = Vec::new();
        draw_record.extend_from_slice(&vertex_va.to_le_bytes());
        draw_record.extend_from_slice(&36u32.to_le_bytes());
        draw_record.extend_from_slice(&12u32.to_le_bytes());
        for value in [3u32, 1, 0, 0] {
            draw_record.extend_from_slice(&value.to_le_bytes());
        }
        guest
            .d3d12
            .write_resource_buffer(draw_arguments, 0, &draw_record)
            .unwrap();

        guest
            .call(Iface::CommandList, "SetPipelineState", &[list, pso])
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "OMSetRenderTargets",
                &[list, 1, 0x9420, 0, 0],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "IASetVertexBuffers",
                &[list, 0, 1, 0xcb20],
            )
            .unwrap();
        guest
            .call(Iface::CommandList, "IASetIndexBuffer", &[list, 0xcb00])
            .unwrap();
        guest
            .call(Iface::CommandList, "IASetPrimitiveTopology", &[list, 4])
            .unwrap();
        guest
            .call(Iface::CommandList, "RSSetViewports", &[list, 1, 0xcb40])
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "DrawIndexedInstanced",
                &[list, 3, 1, 0, 0, 0],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "ExecuteIndirect",
                &[list, signature, 1, arguments, 0, 0, 0],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "OMSetRenderTargets",
                &[list, 1, 0x9430, 0, 0],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "ExecuteIndirect",
                &[list, draw_signature, 1, draw_arguments, 0, 0, 0],
            )
            .unwrap();
        guest.call(Iface::CommandList, "Close", &[list]).unwrap();
        guest.memory.write_u64(0x9300, list).unwrap();
        guest
            .call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300])
            .unwrap();

        let image = match &guest.d3d12.live(target).unwrap().kind {
            Kind::Resource(resource) => resource.bytes.clone(),
            _ => panic!("target must remain a resource"),
        };
        let covered = image
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] == 255)
            .count();
        assert!(covered > 0, "indexed triangle covers pixels: {image:02x?}");
        for pixel in image.as_chunks::<4>().0 {
            assert!(
                *pixel == [255, 0, 0, 255] || *pixel == [0, 0, 0, 0],
                "solid red or clear pixel, got {pixel:02x?}"
            );
        }
        let second_image = match &guest.d3d12.live(second_target).unwrap().kind {
            Kind::Resource(resource) => resource.bytes.clone(),
            _ => panic!("second target must remain a resource"),
        };
        assert!(
            second_image
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] == 255),
            "indirect non-indexed draw covers pixels"
        );
        for pixel in second_image.as_chunks::<4>().0 {
            assert!(
                *pixel == [255, 0, 0, 255] || *pixel == [0, 0, 0, 0],
                "solid red or clear pixel, got {pixel:02x?}"
            );
        }
    }

    #[test]
    fn execute_indirect_dispatch_mesh_renders_the_mesh_pipeline() {
        let mut guest = Guest::new();
        let device = guest.create_device();
        guest
            .call(
                Iface::Device,
                "CreateCommandQueue",
                &[device, 0x9200, 0, 0x9100],
            )
            .unwrap();
        let queue = guest.memory.read_u64(0x9100).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandAllocator",
                &[device, 0, 0, 0x9108],
            )
            .unwrap();
        let allocator = guest.memory.read_u64(0x9108).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9118],
            )
            .unwrap();
        let list = guest.memory.read_u64(0x9118).unwrap();

        let root = guest
            .d3d12
            .create(
                &mut guest.memory,
                Iface::RootSig,
                Kind::RootSig(RootSignature {
                    version: 1,
                    flags: 0,
                    parameters: Vec::new(),
                }),
            )
            .unwrap();
        write_mesh_pipeline_stream(&mut guest, root);
        guest
            .call(
                Iface::Device,
                "CreatePipelineState",
                &[device, 0x9a00, 0x9a10, 0x9a20],
            )
            .unwrap();
        let pso = guest.memory.read_u64(0x9a20).unwrap();

        let target = committed_texture_rgba8(&mut guest, device, 8, 8, STATE_RENDER_TARGET);
        guest.memory.write_u32(0x9400, HEAP_RTV).unwrap();
        guest.memory.write_u32(0x9404, 1).unwrap();
        guest.memory.write_u32(0x9408, 0).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateDescriptorHeap",
                &[device, 0x9400, 0, 0x9410],
            )
            .unwrap();
        let heap = guest.memory.read_u64(0x9410).unwrap();
        let handle = guest
            .call(Iface::Heap, "GetCPUDescriptorHandleForHeapStart", &[heap])
            .unwrap();
        guest
            .call(
                Iface::Device,
                "CreateRenderTargetView",
                &[device, target, 0, handle],
            )
            .unwrap();
        guest.memory.write_u64(0x9420, handle).unwrap();

        write_indirect_signature_fixture(&mut guest, &[(10, 0, 0, 0)], 12);
        guest
            .call(
                Iface::Device,
                "CreateCommandSignature",
                &[device, 0xb280, 0, 0xb298, 0xb2c0],
            )
            .unwrap();
        let signature = guest.memory.read_u64(0xb2c0).unwrap();
        let arguments = guest.committed_buffer(device, HEAP_DEFAULT, 1024, STATE_UNORDERED_ACCESS);
        let arguments_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[arguments])
            .unwrap();

        // A bounded SM 6.6 compute pass generates both the count word and the
        // tightly packed DispatchMesh argument record consumed below. Lane zero
        // writes one; the remaining lanes write disjoint zero words.
        use crate::root_signature_codec::Parameter;
        let compute_root = guest
            .d3d12
            .create(
                &mut guest.memory,
                Iface::RootSig,
                Kind::RootSig(RootSignature {
                    version: 1,
                    flags: 0,
                    parameters: vec![Parameter {
                        visibility: 0,
                        binding: Binding::Descriptor {
                            kind: 4,
                            register: 0,
                            space: 0,
                            flags: 0,
                        },
                    }],
                }),
            )
            .unwrap();
        let compute_shader = include_bytes!("../../../../fixtures/dxil/indirect-args-compute.dxil");
        guest.memory.write_bytes(0xc000, compute_shader).unwrap();
        guest.memory.write_u64(0xca00, compute_root).unwrap();
        guest.memory.write_u64(0xca08, 0xc000).unwrap();
        guest
            .memory
            .write_u64(0xca10, compute_shader.len() as u64)
            .unwrap();
        guest
            .call(
                Iface::Device,
                "CreateComputePipelineState",
                &[device, 0xca00, 0, 0xca20],
            )
            .unwrap();
        let compute_pso = guest.memory.read_u64(0xca20).unwrap();

        guest
            .call(Iface::CommandList, "SetPipelineState", &[list, compute_pso])
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "SetComputeRootSignature",
                &[list, compute_root],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "SetComputeRootUnorderedAccessView",
                &[list, 0, arguments_va],
            )
            .unwrap();
        guest
            .call(Iface::CommandList, "Dispatch", &[list, 1, 1, 1])
            .unwrap();
        guest
            .call(Iface::CommandList, "SetPipelineState", &[list, pso])
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "OMSetRenderTargets",
                &[list, 1, 0x9420, 0, 0],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "ExecuteIndirect",
                &[list, signature, 4, arguments, 256, arguments, 0],
            )
            .unwrap();
        guest.call(Iface::CommandList, "Close", &[list]).unwrap();
        guest.memory.write_u64(0x9300, list).unwrap();
        guest
            .call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300])
            .unwrap();

        let indirect_words = match &guest.d3d12.live(arguments).unwrap().kind {
            Kind::Resource(resource) => resource.bytes.clone(),
            _ => panic!("argument buffer must remain a resource"),
        };
        assert_eq!(
            u32::from_le_bytes(indirect_words[0..4].try_into().unwrap()),
            1,
            "compute-generated command count"
        );
        assert_eq!(
            indirect_words[256..268],
            [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0],
            "compute-generated DispatchMesh arguments"
        );
        let image = match &guest.d3d12.live(target).unwrap().kind {
            Kind::Resource(resource) => resource.bytes.clone(),
            _ => panic!("target must remain a resource"),
        };
        let covered = image
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] == 255)
            .count();
        assert_eq!(covered, 18);
        assert_eq!(
            &image[(3 * 8 + 4) * 4..(3 * 8 + 4) * 4 + 4],
            &[138, 138, 138, 255]
        );
    }

    #[test]
    fn raytracing_build_copy_compact_and_postbuild_bottom_level() {
        let mut guest = Guest::new();
        let device = guest.create_device();
        guest.memory.write_bytes(0x95a0, &IID_DEVICE5).unwrap();
        guest
            .call(Iface::Device, "QueryInterface", &[device, 0x95a0, 0x95b0])
            .unwrap();
        let device5 = guest.memory.read_u64(0x95b0).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandQueue",
                &[device, 0x9200, 0, 0x9100],
            )
            .unwrap();
        let queue = guest.memory.read_u64(0x9100).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandAllocator",
                &[device, 0, 0, 0x9108],
            )
            .unwrap();
        let allocator = guest.memory.read_u64(0x9108).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9118],
            )
            .unwrap();
        let list = guest.memory.read_u64(0x9118).unwrap();
        guest
            .memory
            .write_bytes(0x9500, &IID_COMMAND_LIST4)
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "QueryInterface",
                &[list, 0x9500, 0x9510],
            )
            .unwrap();
        let list4 = guest.memory.read_u64(0x9510).unwrap();

        let vertices = guest.committed_buffer(device, HEAP_UPLOAD, 64, STATE_GENERIC_READ);
        let vertex_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[vertices])
            .unwrap();
        let mut vertex_bytes = Vec::new();
        for value in [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0] {
            vertex_bytes.extend_from_slice(&value.to_le_bytes());
        }
        guest
            .d3d12
            .write_resource_buffer(vertices, 0, &vertex_bytes)
            .unwrap();
        let blas = guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let scratch = guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let clone = guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let compact = guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let instances = guest.committed_buffer(device, HEAP_UPLOAD, 128, STATE_GENERIC_READ);
        let tlas = guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let tlas_scratch =
            guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let info = guest.committed_buffer(device, HEAP_DEFAULT, 64, STATE_UNORDERED_ACCESS);
        let serialized_blas =
            guest.committed_buffer(device, HEAP_DEFAULT, 4096, STATE_UNORDERED_ACCESS);
        let serialized_tlas =
            guest.committed_buffer(device, HEAP_DEFAULT, 4096, STATE_UNORDERED_ACCESS);
        let deserialized_blas =
            guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let deserialized_tlas =
            guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let mut gpuva = |resource| {
            guest
                .call(Iface::Resource, "GetGPUVirtualAddress", &[resource])
                .unwrap()
        };
        let (
            blas_va,
            scratch_va,
            clone_va,
            compact_va,
            instances_va,
            tlas_va,
            tlas_scratch_va,
            info_va,
            serialized_blas_va,
            serialized_tlas_va,
            deserialized_blas_va,
            deserialized_tlas_va,
        ) = (
            gpuva(blas),
            gpuva(scratch),
            gpuva(clone),
            gpuva(compact),
            gpuva(instances),
            gpuva(tlas),
            gpuva(tlas_scratch),
            gpuva(info),
            gpuva(serialized_blas),
            gpuva(serialized_tlas),
            gpuva(deserialized_blas),
            gpuva(deserialized_tlas),
        );

        // One non-indexed R32G32B32_FLOAT triangle geometry.
        guest.memory.write_u32(0x9700, 0).unwrap();
        guest.memory.write_u32(0x9704, 1).unwrap();
        guest.memory.write_u32(0x9714, 6).unwrap();
        guest.memory.write_u32(0x971c, 3).unwrap();
        guest.memory.write_u64(0x9728, vertex_va).unwrap();
        guest.memory.write_u64(0x9730, 12).unwrap();
        // D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC.
        guest.memory.write_u64(0x9800, blas_va).unwrap();
        guest.memory.write_u32(0x9808, 1).unwrap();
        guest.memory.write_u32(0x980c, 0).unwrap();
        guest.memory.write_u32(0x9810, 1).unwrap();
        guest.memory.write_u32(0x9814, 0).unwrap();
        guest.memory.write_u64(0x9818, 0x9700).unwrap();
        guest.memory.write_u64(0x9820, 0).unwrap();
        guest.memory.write_u64(0x9828, scratch_va).unwrap();
        guest
            .call(
                Iface::CommandList4,
                "BuildRaytracingAccelerationStructure",
                &[list4, 0x9800],
            )
            .unwrap();
        let mut instance_bytes = Vec::new();
        for value in [
            1.0f32, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0,
        ] {
            instance_bytes.extend_from_slice(&value.to_le_bytes());
        }
        instance_bytes.extend_from_slice(&0x0100_0007u32.to_le_bytes());
        instance_bytes.extend_from_slice(&0u32.to_le_bytes());
        instance_bytes.extend_from_slice(&blas_va.to_le_bytes());
        guest
            .d3d12
            .write_resource_buffer(instances, 0, &instance_bytes)
            .unwrap();
        guest.memory.write_u64(0x9840, tlas_va).unwrap();
        guest.memory.write_u32(0x9848, 0).unwrap();
        guest.memory.write_u32(0x984c, 0).unwrap();
        guest.memory.write_u32(0x9850, 1).unwrap();
        guest.memory.write_u32(0x9854, 0).unwrap();
        guest.memory.write_u64(0x9858, instances_va).unwrap();
        guest.memory.write_u64(0x9860, 0).unwrap();
        guest.memory.write_u64(0x9868, tlas_scratch_va).unwrap();
        guest
            .call(
                Iface::CommandList4,
                "BuildRaytracingAccelerationStructure",
                &[list4, 0x9840],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList4,
                "CopyRaytracingAccelerationStructure",
                &[list4, clone_va, blas_va, 0],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList4,
                "CopyRaytracingAccelerationStructure",
                &[list4, compact_va, blas_va, 1],
            )
            .unwrap();
        guest.memory.write_u64(0x9880, info_va).unwrap();
        guest.memory.write_u32(0x9888, 0).unwrap();
        guest.memory.write_u64(0x9890, compact_va).unwrap();
        guest
            .call(
                Iface::CommandList4,
                "EmitRaytracingAccelerationStructurePostbuildInfo",
                &[list4, 0x9880, 1, 0x9890],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList4,
                "CopyRaytracingAccelerationStructure",
                &[list4, serialized_blas_va, blas_va, 3],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList4,
                "CopyRaytracingAccelerationStructure",
                &[list4, serialized_tlas_va, tlas_va, 3],
            )
            .unwrap();
        guest.memory.write_u64(0x98a0, info_va + 16).unwrap();
        guest.memory.write_u32(0x98a8, 2).unwrap();
        guest.memory.write_u64(0x98b0, blas_va).unwrap();
        guest.memory.write_u64(0x98b8, tlas_va).unwrap();
        guest
            .call(
                Iface::CommandList4,
                "EmitRaytracingAccelerationStructurePostbuildInfo",
                &[list4, 0x98a0, 2, 0x98b0],
            )
            .unwrap();
        guest.call(Iface::CommandList4, "Close", &[list4]).unwrap();
        guest.memory.write_u64(0x9300, list4).unwrap();
        guest
            .call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300])
            .unwrap();

        let built = guest
            .d3d12
            .acceleration_structures
            .get(&blas_va)
            .expect("built BLAS");
        assert_eq!(built.ty, 1);
        assert_eq!(built.elements, 1);
        assert_eq!(
            built.triangles,
            vec![[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]]
        );
        let built_triangles = built.triangles.clone();
        let top = guest
            .d3d12
            .acceleration_structures
            .get(&tlas_va)
            .expect("built TLAS");
        assert_eq!(top.ty, 0);
        assert_eq!(top.instances.len(), 1);
        assert_eq!(top.instances[0].id, 7);
        assert_eq!(top.instances[0].mask, 1);
        assert_eq!(top.instances[0].blas, blas_va);
        assert_eq!(top.instances[0].transform[0], [1.0, 0.0, 0.0, 0.0]);
        assert!(guest.d3d12.acceleration_structures.contains_key(&clone_va));
        assert!(
            guest
                .d3d12
                .acceleration_structures
                .get(&compact_va)
                .expect("compacted copy")
                .compacted
        );
        let info_bytes = match &guest.d3d12.live(info).unwrap().kind {
            Kind::Resource(resource) => resource.bytes.clone(),
            _ => panic!("info resource"),
        };
        assert_eq!(
            u64::from_le_bytes(info_bytes[..8].try_into().unwrap()),
            256,
            "one-triangle compacted CPU-reference size"
        );

        let serialized_blas_bytes = match &guest.d3d12.live(serialized_blas).unwrap().kind {
            Kind::Resource(resource) => resource.bytes.clone(),
            _ => panic!("serialized BLAS resource"),
        };
        let serialized_tlas_bytes = match &guest.d3d12.live(serialized_tlas).unwrap().kind {
            Kind::Resource(resource) => resource.bytes.clone(),
            _ => panic!("serialized TLAS resource"),
        };
        let blas_serialized_size =
            u64::from_le_bytes(serialized_blas_bytes[32..40].try_into().unwrap());
        let tlas_serialized_size =
            u64::from_le_bytes(serialized_tlas_bytes[32..40].try_into().unwrap());
        assert_eq!(blas_serialized_size, 256);
        assert_eq!(tlas_serialized_size, 256);
        assert_eq!(
            u64::from_le_bytes(info_bytes[16..24].try_into().unwrap()),
            blas_serialized_size
        );
        assert_eq!(
            u64::from_le_bytes(info_bytes[24..32].try_into().unwrap()),
            0,
            "BLAS serialization has no dependent BLAS pointer list"
        );
        assert_eq!(
            u64::from_le_bytes(info_bytes[32..40].try_into().unwrap()),
            tlas_serialized_size
        );
        assert_eq!(
            u64::from_le_bytes(info_bytes[40..48].try_into().unwrap()),
            1,
            "one-instance TLAS serialization reports one pointer"
        );
        assert_eq!(
            u64::from_le_bytes(serialized_tlas_bytes[64..72].try_into().unwrap()),
            blas_va,
            "serialized TLAS pointer list initially refers to the original BLAS"
        );
        guest
            .memory
            .write_bytes(0x99c0, &serialized_tlas_bytes[..32])
            .unwrap();
        assert_eq!(
            guest.call(
                Iface::Device5,
                "CheckDriverMatchingIdentifier",
                &[device5, 0, 0x99c0],
            ),
            Ok(0),
            "exact Xenora identifier is compatible"
        );
        assert_eq!(
            guest.call(
                Iface::Device5,
                "CheckDriverMatchingIdentifier",
                &[device5, 1, 0x99c0],
            ),
            Ok(1),
            "application-specific driver state is outside this type"
        );
        guest.memory.write_u8(0x99c0, 0xff).unwrap();
        assert_eq!(
            guest.call(
                Iface::Device5,
                "CheckDriverMatchingIdentifier",
                &[device5, 0, 0x99c0],
            ),
            Ok(2),
            "unknown driver GUID is unrecognized"
        );
        guest
            .memory
            .write_bytes(0x99c0, &serialized_tlas_bytes[..32])
            .unwrap();
        guest.memory.write_u8(0x99d0, 2).unwrap();
        assert_eq!(
            guest.call(
                Iface::Device5,
                "CheckDriverMatchingIdentifier",
                &[device5, 0, 0x99c0],
            ),
            Ok(3),
            "same driver with a different opaque version is incompatible"
        );

        // Applications relocate the post-header BLAS pointer list before
        // deserialization. Point it at the not-yet-populated destination BLAS,
        // then deserialize the BLAS and dependent TLAS in that order.
        guest
            .d3d12
            .write_resource_buffer(serialized_tlas, 64, &deserialized_blas_va.to_le_bytes())
            .unwrap();
        guest
            .call(Iface::CommandList4, "Reset", &[list4, allocator, 0])
            .unwrap();
        guest
            .call(
                Iface::CommandList4,
                "CopyRaytracingAccelerationStructure",
                &[list4, deserialized_blas_va, serialized_blas_va, 4],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList4,
                "CopyRaytracingAccelerationStructure",
                &[list4, deserialized_tlas_va, serialized_tlas_va, 4],
            )
            .unwrap();
        guest.call(Iface::CommandList4, "Close", &[list4]).unwrap();
        guest.memory.write_u64(0x9300, list4).unwrap();
        guest
            .call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300])
            .unwrap();

        let roundtrip_blas = guest
            .d3d12
            .acceleration_structures
            .get(&deserialized_blas_va)
            .expect("deserialized BLAS");
        assert_eq!(roundtrip_blas.triangles, built_triangles);
        assert!(
            guest
                .d3d12
                .software_blas
                .contains_key(&deserialized_blas_va)
        );
        let roundtrip_tlas = guest
            .d3d12
            .acceleration_structures
            .get(&deserialized_tlas_va)
            .expect("deserialized TLAS");
        assert_eq!(roundtrip_tlas.instances.len(), 1);
        assert_eq!(roundtrip_tlas.instances[0].blas, deserialized_blas_va);
        assert_eq!(roundtrip_tlas.instances[0].id, 7);
        assert!(
            guest
                .d3d12
                .software_tlas
                .contains_key(&deserialized_tlas_va)
        );
        let deserialized_handle = guest.d3d12.software_tlas[&deserialized_tlas_va];
        let hit = {
            use xenora_ref::raytracing::{Backend, Ray, TraceOptions};
            guest
                .d3d12
                .software_raytracing
                .lock()
                .expect("software raytracing")
                .trace(
                    deserialized_handle,
                    &[Ray {
                        origin: [0.25, 0.25, -1.0],
                        direction: [0.0, 0.0, 1.0],
                        t_min: 0.0,
                        t_max: 16.0,
                        mask: 1,
                    }],
                    TraceOptions::default(),
                )
                .expect("deserialized TLAS traces")
                .remove(0)
                .expect("deserialized triangle hit")
        };
        assert_eq!(hit.distance, 1.0);
        assert_eq!(hit.primitive_id, 0);

        // Corrupting the typed payload must fail rather than materializing a
        // partially decoded acceleration structure.
        guest
            .d3d12
            .write_resource_buffer(serialized_blas, 80, &[2])
            .unwrap();
        guest
            .call(Iface::CommandList4, "Reset", &[list4, allocator, 0])
            .unwrap();
        guest
            .call(
                Iface::CommandList4,
                "CopyRaytracingAccelerationStructure",
                &[list4, deserialized_blas_va, serialized_blas_va, 4],
            )
            .unwrap();
        guest.call(Iface::CommandList4, "Close", &[list4]).unwrap();
        guest.memory.write_u64(0x9300, list4).unwrap();
        assert_eq!(
            guest.call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300]),
            Err(E_INVALIDARG)
        );
    }

    #[test]
    fn dxil_rayquery_dispatch_uses_built_tlas_and_exact_uav_output() {
        let mut guest = Guest::new();
        let device = guest.create_device();
        guest.memory.write_bytes(0x9500, &IID_DEVICE5).unwrap();
        guest
            .call(Iface::Device, "QueryInterface", &[device, 0x9500, 0x9510])
            .unwrap();
        let device5 = guest.memory.read_u64(0x9510).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandQueue",
                &[device, 0x9200, 0, 0x9100],
            )
            .unwrap();
        let queue = guest.memory.read_u64(0x9100).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandAllocator",
                &[device, 0, 0, 0x9108],
            )
            .unwrap();
        let allocator = guest.memory.read_u64(0x9108).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9118],
            )
            .unwrap();
        let list = guest.memory.read_u64(0x9118).unwrap();
        guest
            .memory
            .write_bytes(0x9520, &IID_COMMAND_LIST4)
            .unwrap();
        guest
            .call(
                Iface::CommandList,
                "QueryInterface",
                &[list, 0x9520, 0x9530],
            )
            .unwrap();
        let list4 = guest.memory.read_u64(0x9530).unwrap();

        use crate::root_signature_codec::Parameter;
        let root_signature = RootSignature {
            version: 1,
            flags: 0,
            parameters: vec![
                Parameter {
                    visibility: 0,
                    binding: Binding::Descriptor {
                        kind: 3,
                        register: 0,
                        space: 0,
                        flags: 0,
                    },
                },
                Parameter {
                    visibility: 0,
                    binding: Binding::Descriptor {
                        kind: 4,
                        register: 0,
                        space: 0,
                        flags: 0,
                    },
                },
            ],
        };
        let root = guest
            .d3d12
            .create(
                &mut guest.memory,
                Iface::RootSig,
                Kind::RootSig(root_signature),
            )
            .unwrap();
        let shader = include_bytes!("../../../../fixtures/dxil/rayquery-compute.dxil");
        guest.memory.write_bytes(0x7400, shader).unwrap();
        // A minimal pipeline-state stream containing only the nonempty root
        // signature and CS bytecode subobjects.
        let stream = 0xc000u64;
        guest
            .memory
            .write_u32(stream, pipeline_stream::TYPE_ROOT_SIGNATURE)
            .unwrap();
        guest.memory.write_u64(stream + 8, root).unwrap();
        guest
            .memory
            .write_u32(stream + 16, pipeline_stream::TYPE_CS)
            .unwrap();
        guest.memory.write_u64(stream + 24, 0x7400).unwrap();
        guest
            .memory
            .write_u64(stream + 32, shader.len() as u64)
            .unwrap();
        guest.memory.write_u64(0x9a00, 40).unwrap();
        guest.memory.write_u64(0x9a08, stream).unwrap();
        guest.memory.write_bytes(0x9a10, &IID_PSO).unwrap();
        guest
            .call(
                Iface::Device5,
                "CreatePipelineState",
                &[device5, 0x9a00, 0x9a10, 0x9a20],
            )
            .unwrap();
        let pso = guest.memory.read_u64(0x9a20).unwrap();

        let vertices = guest.committed_buffer(device, HEAP_UPLOAD, 64, STATE_GENERIC_READ);
        let vertex_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[vertices])
            .unwrap();
        let mut vertex_bytes = Vec::new();
        for value in [-1.0f32, -1.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, 0.0] {
            vertex_bytes.extend_from_slice(&value.to_le_bytes());
        }
        guest
            .d3d12
            .write_resource_buffer(vertices, 0, &vertex_bytes)
            .unwrap();
        let updated_vertices = guest.committed_buffer(device, HEAP_UPLOAD, 64, STATE_GENERIC_READ);
        let updated_vertex_va = guest
            .call(Iface::Resource, "GetGPUVirtualAddress", &[updated_vertices])
            .unwrap();
        // Same topology and XY positions, moved from z=0 to z=0.5. A correct
        // BLAS update halves the ray distance while preserving barycentrics.
        let mut updated_vertex_bytes = Vec::new();
        for value in [-1.0f32, -1.0, 0.5, 1.0, -1.0, 0.5, 0.0, 1.0, 0.5] {
            updated_vertex_bytes.extend_from_slice(&value.to_le_bytes());
        }
        guest
            .d3d12
            .write_resource_buffer(updated_vertices, 0, &updated_vertex_bytes)
            .unwrap();
        let blas = guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let scratch = guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let instances = guest.committed_buffer(device, HEAP_UPLOAD, 128, STATE_GENERIC_READ);
        let updated_instances =
            guest.committed_buffer(device, HEAP_UPLOAD, 128, STATE_GENERIC_READ);
        let tlas = guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let tlas_scratch =
            guest.committed_buffer(device, HEAP_DEFAULT, 512, STATE_UNORDERED_ACCESS);
        let output_initial =
            guest.committed_buffer(device, HEAP_DEFAULT, 2048, STATE_UNORDERED_ACCESS);
        let output_updated =
            guest.committed_buffer(device, HEAP_DEFAULT, 2048, STATE_UNORDERED_ACCESS);
        let mut gpuva = |resource| {
            guest
                .call(Iface::Resource, "GetGPUVirtualAddress", &[resource])
                .unwrap()
        };
        let (
            blas_va,
            scratch_va,
            instances_va,
            updated_instances_va,
            tlas_va,
            tlas_scratch_va,
            output_initial_va,
            output_updated_va,
        ) = (
            gpuva(blas),
            gpuva(scratch),
            gpuva(instances),
            gpuva(updated_instances),
            gpuva(tlas),
            gpuva(tlas_scratch),
            gpuva(output_initial),
            gpuva(output_updated),
        );

        // One opaque non-indexed R32G32B32_FLOAT triangle matching the
        // independent xenora-dxil RayQuery witness scene.
        guest.memory.write_u32(0x9700, 0).unwrap();
        guest.memory.write_u32(0x9704, 1).unwrap();
        guest.memory.write_u32(0x9714, 6).unwrap();
        guest.memory.write_u32(0x971c, 3).unwrap();
        guest.memory.write_u64(0x9728, vertex_va).unwrap();
        guest.memory.write_u64(0x9730, 12).unwrap();
        guest.memory.write_u64(0x9800, blas_va).unwrap();
        guest.memory.write_u32(0x9808, 1).unwrap();
        guest.memory.write_u32(0x980c, 1).unwrap();
        guest.memory.write_u32(0x9810, 1).unwrap();
        guest.memory.write_u32(0x9814, 0).unwrap();
        guest.memory.write_u64(0x9818, 0x9700).unwrap();
        guest.memory.write_u64(0x9820, 0).unwrap();
        guest.memory.write_u64(0x9828, scratch_va).unwrap();
        guest
            .call(
                Iface::CommandList4,
                "BuildRaytracingAccelerationStructure",
                &[list4, 0x9800],
            )
            .unwrap();

        // Separate updated geometry input. It must not overwrite the initial
        // descriptor because all commands execute later in recorded order.
        guest.memory.write_u32(0x9740, 0).unwrap();
        guest.memory.write_u32(0x9744, 1).unwrap();
        guest.memory.write_u32(0x9754, 6).unwrap();
        guest.memory.write_u32(0x975c, 3).unwrap();
        guest.memory.write_u64(0x9768, updated_vertex_va).unwrap();
        guest.memory.write_u64(0x9770, 12).unwrap();

        // Initially the first instance is translated away and the second is
        // the identity instance. The updated descriptor buffer swaps those
        // transforms, so a correct TLAS update changes the committed instance.
        let make_instances = |first_away: bool| {
            let first_x = if first_away { 10.0 } else { 0.0 };
            let second_x = if first_away { 0.0 } else { 10.0 };
            let mut bytes = Vec::new();
            for x in [first_x, second_x] {
                for value in [
                    1.0f32, 0.0, 0.0, x, //
                    0.0, 1.0, 0.0, 0.0, //
                    0.0, 0.0, 1.0, 0.0,
                ] {
                    bytes.extend_from_slice(&value.to_le_bytes());
                }
                bytes.extend_from_slice(&0xff00_0000u32.to_le_bytes());
                bytes.extend_from_slice(&0u32.to_le_bytes());
                bytes.extend_from_slice(&blas_va.to_le_bytes());
            }
            bytes
        };
        guest
            .d3d12
            .write_resource_buffer(instances, 0, &make_instances(true))
            .unwrap();
        guest
            .d3d12
            .write_resource_buffer(updated_instances, 0, &make_instances(false))
            .unwrap();
        guest.memory.write_u64(0x9840, tlas_va).unwrap();
        guest.memory.write_u32(0x9848, 0).unwrap();
        guest.memory.write_u32(0x984c, 1).unwrap();
        guest.memory.write_u32(0x9850, 2).unwrap();
        guest.memory.write_u32(0x9854, 0).unwrap();
        guest.memory.write_u64(0x9858, instances_va).unwrap();
        guest.memory.write_u64(0x9860, 0).unwrap();
        guest.memory.write_u64(0x9868, tlas_scratch_va).unwrap();
        guest
            .call(
                Iface::CommandList4,
                "BuildRaytracingAccelerationStructure",
                &[list4, 0x9840],
            )
            .unwrap();

        guest
            .call(Iface::CommandList4, "SetPipelineState", &[list4, pso])
            .unwrap();
        guest
            .call(
                Iface::CommandList4,
                "SetComputeRootShaderResourceView",
                &[list4, 0, tlas_va],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList4,
                "SetComputeRootUnorderedAccessView",
                &[list4, 1, output_initial_va],
            )
            .unwrap();
        guest
            .call(Iface::CommandList4, "Dispatch", &[list4, 1, 1, 1])
            .unwrap();

        // In-place BLAS refit first: identical one-triangle topology and
        // opacity, with positions read from the updated vertex buffer. The
        // TLAS is updated afterwards before traversal, as required when a
        // referenced BLAS changes.
        guest.memory.write_u64(0x98c0, blas_va).unwrap();
        guest.memory.write_u32(0x98c8, 1).unwrap();
        guest.memory.write_u32(0x98cc, 0x21).unwrap();
        guest.memory.write_u32(0x98d0, 1).unwrap();
        guest.memory.write_u32(0x98d4, 0).unwrap();
        guest.memory.write_u64(0x98d8, 0x9740).unwrap();
        guest.memory.write_u64(0x98e0, blas_va).unwrap();
        guest.memory.write_u64(0x98e8, scratch_va).unwrap();
        guest
            .call(
                Iface::CommandList4,
                "BuildRaytracingAccelerationStructure",
                &[list4, 0x98c0],
            )
            .unwrap();
        // In-place TLAS update: the destination and source are the same TLAS,
        // the original build allowed updates, and the input carries
        // PERFORM_UPDATE|ALLOW_UPDATE with the swapped instance transforms.
        guest.memory.write_u64(0x9880, tlas_va).unwrap();
        guest.memory.write_u32(0x9888, 0).unwrap();
        guest.memory.write_u32(0x988c, 0x21).unwrap();
        guest.memory.write_u32(0x9890, 2).unwrap();
        guest.memory.write_u32(0x9894, 0).unwrap();
        guest
            .memory
            .write_u64(0x9898, updated_instances_va)
            .unwrap();
        guest.memory.write_u64(0x98a0, tlas_va).unwrap();
        guest.memory.write_u64(0x98a8, tlas_scratch_va).unwrap();
        guest
            .call(
                Iface::CommandList4,
                "BuildRaytracingAccelerationStructure",
                &[list4, 0x9880],
            )
            .unwrap();
        guest
            .call(
                Iface::CommandList4,
                "SetComputeRootUnorderedAccessView",
                &[list4, 1, output_updated_va],
            )
            .unwrap();
        guest
            .call(Iface::CommandList4, "Dispatch", &[list4, 1, 1, 1])
            .unwrap();
        guest.call(Iface::CommandList4, "Close", &[list4]).unwrap();
        guest.memory.write_u64(0x9300, list4).unwrap();
        guest
            .call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300])
            .unwrap();

        let verify_output = |resource, instance, distance: f32| {
            let bytes = match &guest.d3d12.live(resource).unwrap().kind {
                Kind::Resource(resource) => resource.bytes.clone(),
                _ => panic!("output must remain a resource"),
            };
            let mut expected_lane = vec![
                0,
                1,
                distance.to_bits(),
                0.25f32.to_bits(),
                0.5f32.to_bits(),
                0,
                instance,
                1,
                0.0f32.to_bits(),
                0.0f32.to_bits(),
                1.0f32.to_bits(),
                0.0f32.to_bits(),
                0.0f32.to_bits(),
                (-1.0f32).to_bits(),
                0.0f32.to_bits(),
                0x5150,
            ];
            expected_lane.resize(16, 0);
            for lane in 0..32usize {
                let words = bytes[lane * 64..lane * 64 + 64]
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|word| u32::from_le_bytes(*word))
                    .collect::<Vec<_>>();
                assert_eq!(words, expected_lane, "instance {instance} lane {lane}");
            }
        };
        verify_output(output_initial, 1, 1.0);
        verify_output(output_updated, 0, 0.5);
    }

    #[test]
    fn barrier_violation_fails_the_copy() {
        let mut guest = Guest::new();
        let device = guest.create_device();
        let upload = guest.committed_buffer(device, HEAP_UPLOAD, 256, STATE_GENERIC_READ);
        // A default-heap resource in COMMON state admits copies; move it to
        // RENDER_TARGET instead, where copies are a documented violation.
        let target = guest.committed_buffer(device, HEAP_DEFAULT, 256, 0x4u32);
        guest
            .call(
                Iface::Device,
                "CreateCommandQueue",
                &[device, 0x9200, 0, 0x9100],
            )
            .unwrap();
        let queue = guest.memory.read_u64(0x9100).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandAllocator",
                &[device, 0, 0, 0x9108],
            )
            .unwrap();
        let allocator = guest.memory.read_u64(0x9108).unwrap();
        guest
            .call(
                Iface::Device,
                "CreateCommandList",
                &[device, 0, 0, allocator, 0, 0, 0x9118],
            )
            .unwrap();
        let list = guest.memory.read_u64(0x9118).unwrap();
        guest
            .call(
                Iface::CommandList,
                "CopyBufferRegion",
                &[list, target, 0, upload, 0, 32],
            )
            .unwrap();
        guest.call(Iface::CommandList, "Close", &[list]).unwrap();
        guest.memory.write_u64(0x9300, list).unwrap();
        assert_eq!(
            guest.call(Iface::Queue, "ExecuteCommandLists", &[queue, 1, 0x9300]),
            Err(E_FAIL)
        );
    }
}
