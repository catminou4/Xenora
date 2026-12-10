// SPDX-License-Identifier: GPL-3.0-or-later

//! Direct integration of DirectStorage requests with live COM D3D12 objects.
//! The calls use the same synthetic vtable dispatch boundary as guest code;
//! no host-side back door writes or inspects resource bytes.

use std::sync::Arc;
use xenora_loader::cpu::{CpuState, Register};
use xenora_loader::import_table::ImportName;
use xenora_loader::imports::{ImportRegistry, Win64Args};
use xenora_loader::memory::{GuestMemory, MemoryPermissions};
use xenora_loader::services::{MockClock, ServicesState, register_standard_services};

const SCRATCH: u64 = 0x5_0000;
const SCRATCH_SIZE: u64 = 0x2_0000;
const STACK: u64 = 0x8_0000;
const RSP: u64 = STACK + 0x800;
const S_OK: u32 = 0;
const E_INVALIDARG: u32 = 0x8007_0057;
const E_DSTORAGE_DECOMPRESSION_ERROR: u32 = 0x8924_0030;
const WAIT_OBJECT_0: u32 = 0;

const IID_D3D12_DEVICE: [u8; 16] = [
    0x30, 0x98, 0x98, 0x18, 0x82, 0x1b, 0xe9, 0x4a, 0xb5, 0x6e, 0x0e, 0x43, 0x40, 0x38, 0xe2, 0x0c,
];
const IID_D3D12_RESOURCE: [u8; 16] = [
    0xcd, 0x23, 0x64, 0x69, 0x4c, 0x7c, 0xc1, 0x4e, 0x8c, 0x53, 0xbe, 0xeb, 0x01, 0x48, 0x59, 0x20,
];
const IID_DSTORAGE_FACTORY: [u8; 16] = [
    0x0c, 0xea, 0x24, 0x69, 0xcd, 0xc3, 0x26, 0x48, 0xb1, 0x0a, 0xf6, 0x4f, 0x4e, 0xd9, 0x27, 0xc1,
];
const IID_DSTORAGE_QUEUE1: [u8; 16] = [
    0x2c, 0x48, 0x2f, 0xdd, 0xff, 0x5e, 0xe8, 0x41, 0x9c, 0x9e, 0xd2, 0x37, 0x4b, 0x27, 0x81, 0x28,
];
const IID_DSTORAGE_STATUS: [u8; 16] = [
    0x87, 0x75, 0x39, 0x82, 0xd5, 0x7c, 0x3b, 0x45, 0xa0, 0x2e, 0x31, 0x37, 0x9b, 0xd6, 0x46, 0x56,
];

const BUFFER_ZSTD: &[u8] = include_bytes!("dstorage-zstd-vectors/buffer.zst");
const BUFFER_PLAIN: &[u8] = include_bytes!("dstorage-zstd-vectors/buffer.plain");
const MIP0_ZSTD: &[u8] = include_bytes!("dstorage-zstd-vectors/mip0.zst");
const MIP0_PLAIN: &[u8] = include_bytes!("dstorage-zstd-vectors/mip0.plain");
const MIPS_ZSTD: &[u8] = include_bytes!("dstorage-zstd-vectors/mips.zst");
const MIPS_PLAIN: &[u8] = include_bytes!("dstorage-zstd-vectors/mips.plain");
const GMIP0_GDEFLATE: &[u8] = include_bytes!("dstorage-zstd-vectors/gmip0.gd");
const GMIP0_PLAIN: &[u8] = include_bytes!("dstorage-zstd-vectors/gmip0.plain");
const GMIPS_GDEFLATE: &[u8] = include_bytes!("dstorage-zstd-vectors/gmips.gd");
const GMIPS_PLAIN: &[u8] = include_bytes!("dstorage-zstd-vectors/gmips.plain");

struct Guest {
    registry: ImportRegistry,
    _state: Arc<ServicesState>,
    memory: GuestMemory,
    cpu: CpuState,
}

impl Guest {
    fn new() -> Self {
        let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
        let mut registry = ImportRegistry::new();
        register_standard_services(&mut registry, Arc::clone(&state));
        let mut memory = GuestMemory::new();
        memory
            .map_region(
                SCRATCH,
                SCRATCH_SIZE as usize,
                MemoryPermissions::READ_WRITE,
            )
            .unwrap();
        memory
            .map_region(STACK, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        let cpu = CpuState::new(0, RSP);
        Self {
            registry,
            _state: state,
            memory,
            cpu,
        }
    }

    fn write_args(&mut self, rcx: u64, rdx: u64, r8: u64, r9: u64, stack: &[u64]) -> Win64Args {
        for (index, value) in stack.iter().enumerate() {
            let at = RSP + 40 + index as u64 * 8;
            self.memory.write_u64(at, *value).unwrap();
        }
        Win64Args {
            rcx,
            rdx,
            r8,
            r9,
            rsp: RSP,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn call(
        &mut self,
        module: &str,
        symbol: &str,
        rcx: u64,
        rdx: u64,
        r8: u64,
        r9: u64,
        stack: &[u64],
    ) -> u64 {
        let args = self.write_args(rcx, rdx, r8, r9, stack);
        let descriptor = self
            .registry
            .resolve(module, &ImportName::Name(symbol.to_owned()))
            .unwrap_or_else(|| panic!("missing {module}!{symbol}"));
        (descriptor.handler)(&args, &mut self.cpu, &mut self.memory).expect("service dispatch")
    }

    fn com(&mut self, object: u64, slot: u64, a1: u64, a2: u64, a3: u64, stack: &[u64]) -> u64 {
        let args = self.write_args(object, a1, a2, a3, stack);
        let table = self.memory.read_u64(object).unwrap();
        let entry = self.memory.read_u64(table + slot * 8).unwrap();
        self.cpu.set(Register::Rsp, RSP);
        for (register, value) in [
            (Register::Rcx, args.rcx),
            (Register::Rdx, args.rdx),
            (Register::R8, args.r8),
            (Register::R9, args.r9),
        ] {
            self.cpu.set(register, value);
        }
        self.memory.write_u64(RSP, 0x1234).unwrap();
        self.registry
            .dispatch(entry, &mut self.cpu, &mut self.memory)
            .unwrap();
        assert_eq!(self.cpu.rip, 0x1234);
        self.cpu.get(Register::Rax)
    }

    fn read(&self, address: u64, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        self.memory.read_bytes(address, &mut bytes).unwrap();
        bytes
    }
}

fn put16(memory: &mut GuestMemory, at: u64, value: u16) {
    memory.write_bytes(at, &value.to_le_bytes()).unwrap();
}
fn put32(memory: &mut GuestMemory, at: u64, value: u32) {
    memory.write_bytes(at, &value.to_le_bytes()).unwrap();
}
fn put64(memory: &mut GuestMemory, at: u64, value: u64) {
    memory.write_bytes(at, &value.to_le_bytes()).unwrap();
}

fn create_d3d12_device(guest: &mut Guest) -> u64 {
    guest
        .memory
        .write_bytes(SCRATCH, &IID_D3D12_DEVICE)
        .unwrap();
    let out = SCRATCH + 0x10;
    let hr = guest.call(
        "d3d12.dll",
        "D3D12CreateDevice",
        0,
        0xb000,
        SCRATCH,
        out,
        &[],
    ) as u32;
    assert_eq!(hr, S_OK);
    guest.memory.read_u64(out).unwrap()
}

fn create_resource(
    guest: &mut Guest,
    device: u64,
    dimension: u32,
    width: u64,
    height: u32,
    mips: u16,
) -> u64 {
    let heap = SCRATCH + 0x100;
    let desc = SCRATCH + 0x140;
    let iid = SCRATCH + 0x180;
    let out = SCRATCH + 0x190;
    guest.memory.write_bytes(heap, &[2, 0, 0, 0]).unwrap(); // upload heap
    guest.memory.write_bytes(desc, &[0; 48]).unwrap();
    put32(&mut guest.memory, desc, dimension);
    put64(&mut guest.memory, desc + 8, width);
    put32(&mut guest.memory, desc + 16, height);
    put16(&mut guest.memory, desc + 20, 1);
    put16(&mut guest.memory, desc + 22, mips);
    put32(
        &mut guest.memory,
        desc + 24,
        if dimension == 0 { 0 } else { 28 },
    );
    put32(&mut guest.memory, desc + 28, 1);
    guest.memory.write_bytes(iid, &IID_D3D12_RESOURCE).unwrap();
    let hr = guest.com(
        device,
        27,
        heap,
        0,
        desc,
        &[0x400, 0, iid, out], // COPY_DEST, no clear value, riid, out
    ) as u32;
    assert_eq!(hr, S_OK);
    guest.memory.read_u64(out).unwrap()
}

fn create_dstorage_factory(guest: &mut Guest) -> u64 {
    guest
        .memory
        .write_bytes(SCRATCH + 0x200, &IID_DSTORAGE_FACTORY)
        .unwrap();
    let out = SCRATCH + 0x210;
    let hr = guest.call(
        "dstorage.dll",
        "DStorageGetFactory",
        SCRATCH + 0x200,
        out,
        0,
        0,
        &[],
    ) as u32;
    assert_eq!(hr, S_OK);
    guest.memory.read_u64(out).unwrap()
}

fn create_dstorage_queue(guest: &mut Guest, factory: u64, device: u64) -> u64 {
    let desc = SCRATCH + 0x220;
    let iid = SCRATCH + 0x240;
    let out = SCRATCH + 0x250;
    guest.memory.write_bytes(desc, &[0; 32]).unwrap();
    put64(&mut guest.memory, desc, 1); // memory source queue
    put16(&mut guest.memory, desc + 8, 0x80);
    guest.memory.write_bytes(desc + 10, &[0]).unwrap();
    put64(&mut guest.memory, desc + 24, device);
    guest.memory.write_bytes(iid, &IID_DSTORAGE_QUEUE1).unwrap();
    let hr = guest.com(factory, 3, desc, iid, out, &[]) as u32;
    assert_eq!(hr, S_OK);
    guest.memory.read_u64(out).unwrap()
}

fn create_status(guest: &mut Guest, factory: u64) -> u64 {
    let iid = SCRATCH + 0x260;
    let out = SCRATCH + 0x270;
    guest.memory.write_bytes(iid, &IID_DSTORAGE_STATUS).unwrap();
    let hr = guest.com(factory, 5, 8, 0, iid, &[out]) as u32;
    assert_eq!(hr, S_OK);
    guest.memory.read_u64(out).unwrap()
}

fn create_fence(guest: &mut Guest, device: u64) -> u64 {
    let out = SCRATCH + 0x280;
    // The current d3d12 service consumes the output pointer in the fourth
    // argument position. The existing PE witness pins that same implementation
    // boundary; correcting the public CreateFence ABI is outside this change.
    let hr = guest.com(device, 36, 0, 0, out, &[]) as u32;
    assert_eq!(hr, S_OK);
    guest.memory.read_u64(out).unwrap()
}

#[allow(clippy::too_many_arguments)]
fn write_memory_request(
    guest: &mut Guest,
    request: u64,
    source: u64,
    source_len: usize,
    compression: u64,
    destination_type: u8,
    resource: u64,
    uncompressed: usize,
    tag: u64,
) {
    guest.memory.write_bytes(request, &[0; 120]).unwrap();
    put64(&mut guest.memory, request, compression);
    put64(
        &mut guest.memory,
        request + 8,
        1 | u64::from(destination_type) << 1,
    );
    put64(&mut guest.memory, request + 16, source);
    put32(&mut guest.memory, request + 24, source_len as u32);
    put64(&mut guest.memory, request + 40, resource);
    put32(&mut guest.memory, request + 96, uncompressed as u32);
    put64(&mut guest.memory, request + 104, tag);
}

#[allow(clippy::too_many_arguments)]
fn write_memory_zstd_request(
    guest: &mut Guest,
    queue: u64,
    compressed: &[u8],
    source_at: u64,
    request_at: u64,
    destination_type: u8,
    resource: u64,
    uncompressed: usize,
    tag: u64,
) {
    guest.memory.write_bytes(source_at, compressed).unwrap();
    write_memory_request(
        guest,
        request_at,
        source_at,
        compressed.len(),
        2,
        destination_type,
        resource,
        uncompressed,
        tag,
    );
    let _ = queue;
}

#[allow(clippy::too_many_arguments)]
fn write_memory_gdeflate_request(
    guest: &mut Guest,
    queue: u64,
    compressed: &[u8],
    source_at: u64,
    request_at: u64,
    destination_type: u8,
    resource: u64,
    uncompressed: usize,
    tag: u64,
) {
    guest.memory.write_bytes(source_at, compressed).unwrap();
    write_memory_request(
        guest,
        request_at,
        source_at,
        compressed.len(),
        1,
        destination_type,
        resource,
        uncompressed,
        tag,
    );
    let _ = queue;
}

fn enqueue_request(guest: &mut Guest, queue: u64, request_at: u64) {
    let hr = guest.com(queue, 3, request_at, 0, 0, &[]) as u32;
    assert_eq!(hr, S_OK);
}

fn retrieve_error(guest: &mut Guest, queue: u64) -> (u32, u32) {
    let record = SCRATCH + 0x7000;
    let hr = guest.com(queue, 10, record, 0, 0, &[]) as u32;
    assert_eq!(hr, S_OK);
    (
        guest.memory.read_u32(record).unwrap(),
        guest.memory.read_u32(record + 8).unwrap(),
    )
}

#[test]
fn zstd_requests_target_live_d3d12_resources_and_signal_com_fence() {
    let mut guest = Guest::new();
    let device = create_d3d12_device(&mut guest);
    let dstorage = create_dstorage_factory(&mut guest);
    let queue = create_dstorage_queue(&mut guest, dstorage, device);
    let status = create_status(&mut guest, dstorage);
    let buffer = create_resource(&mut guest, device, 0, 1024, 1, 1);
    let texture = create_resource(&mut guest, device, 2, 4, 4, 3);
    let gdtexture = create_resource(&mut guest, device, 2, 4, 4, 3);
    let fence = create_fence(&mut guest, device);
    let event = guest.call("kernel32.dll", "CreateEventW", 0, 1, 0, 0, &[]);
    assert_ne!(event, 0);
    assert_eq!(guest.com(fence, 9, 7, event, 0, &[]) as u32, S_OK);

    write_memory_zstd_request(
        &mut guest,
        queue,
        BUFFER_ZSTD,
        SCRATCH + 0x1000,
        SCRATCH + 0x300,
        1,
        buffer,
        BUFFER_PLAIN.len(),
        0x11,
    );
    put64(&mut guest.memory, SCRATCH + 0x300 + 48, 0);
    put32(
        &mut guest.memory,
        SCRATCH + 0x300 + 56,
        BUFFER_PLAIN.len() as u32,
    );
    enqueue_request(&mut guest, queue, SCRATCH + 0x300);

    write_memory_zstd_request(
        &mut guest,
        queue,
        MIP0_ZSTD,
        SCRATCH + 0x1400,
        SCRATCH + 0x380,
        2,
        texture,
        MIP0_PLAIN.len(),
        0x12,
    );
    put32(&mut guest.memory, SCRATCH + 0x380 + 48, 0);
    for (index, value) in [0, 0, 0, 4, 4, 1].into_iter().enumerate() {
        put32(
            &mut guest.memory,
            SCRATCH + 0x380 + 52 + index as u64 * 4,
            value,
        );
    }
    enqueue_request(&mut guest, queue, SCRATCH + 0x380);

    write_memory_zstd_request(
        &mut guest,
        queue,
        MIPS_ZSTD,
        SCRATCH + 0x1480,
        SCRATCH + 0x400,
        3,
        texture,
        MIPS_PLAIN.len(),
        0x13,
    );
    put32(&mut guest.memory, SCRATCH + 0x400 + 48, 1);
    enqueue_request(&mut guest, queue, SCRATCH + 0x400);

    write_memory_gdeflate_request(
        &mut guest,
        queue,
        GMIP0_GDEFLATE,
        SCRATCH + 0x1800,
        SCRATCH + 0x480,
        2,
        gdtexture,
        GMIP0_PLAIN.len(),
        0x14,
    );
    put32(&mut guest.memory, SCRATCH + 0x480 + 48, 0);
    for (index, value) in [0, 0, 0, 4, 4, 1].into_iter().enumerate() {
        put32(
            &mut guest.memory,
            SCRATCH + 0x480 + 52 + index as u64 * 4,
            value,
        );
    }
    enqueue_request(&mut guest, queue, SCRATCH + 0x480);

    write_memory_gdeflate_request(
        &mut guest,
        queue,
        GMIPS_GDEFLATE,
        SCRATCH + 0x1a00,
        SCRATCH + 0x500,
        3,
        gdtexture,
        GMIPS_PLAIN.len(),
        0x15,
    );
    put32(&mut guest.memory, SCRATCH + 0x500 + 48, 1);
    enqueue_request(&mut guest, queue, SCRATCH + 0x500);

    assert_eq!(guest.com(queue, 4, status, 0, 0, &[]) as u32, S_OK);
    assert_eq!(guest.com(queue, 5, fence, 7, 0, &[]) as u32, S_OK);
    assert_eq!(guest.com(queue, 6, 0, 0, 0, &[]) as u32, S_OK);

    assert_eq!(guest.com(status, 3, 0, 0, 0, &[]), 1);
    assert_eq!(guest.com(status, 4, 0, 0, 0, &[]) as u32, S_OK);
    assert_eq!(guest.com(fence, 8, 0, 0, 0, &[]), 7);
    assert_eq!(
        guest.call("kernel32.dll", "WaitForSingleObject", event, 0, 0, 0, &[]) as u32,
        WAIT_OBJECT_0
    );

    for (resource, expected) in [
        (buffer, BUFFER_PLAIN.to_vec()),
        (texture, [MIP0_PLAIN, MIPS_PLAIN].concat()),
        (gdtexture, [GMIP0_PLAIN, GMIPS_PLAIN].concat()),
    ] {
        let out = SCRATCH + 0x290;
        assert_eq!(guest.com(resource, 8, 0, 0, out, &[]) as u32, S_OK);
        let mapped = guest.memory.read_u64(out).unwrap();
        assert_eq!(guest.read(mapped, expected.len()), expected);
        assert_eq!(guest.com(resource, 9, 0, 0, 0, &[]) as u32, S_OK);
    }
}

#[test]
fn zstd_corruption_and_invalid_d3d12_destinations_are_reported() {
    let mut guest = Guest::new();
    let device = create_d3d12_device(&mut guest);
    let dstorage = create_dstorage_factory(&mut guest);
    let queue = create_dstorage_queue(&mut guest, dstorage, device);
    let status = create_status(&mut guest, dstorage);
    let buffer = create_resource(&mut guest, device, 0, 1024, 1, 1);
    let texture = create_resource(&mut guest, device, 2, 4, 4, 3);

    let mut corrupt = MIP0_ZSTD.to_vec();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 1;
    write_memory_zstd_request(
        &mut guest,
        queue,
        &corrupt,
        SCRATCH + 0x1400,
        SCRATCH + 0x380,
        2,
        texture,
        MIP0_PLAIN.len(),
        0x21,
    );
    put32(&mut guest.memory, SCRATCH + 0x380 + 48, 0);
    for (index, value) in [0, 0, 0, 4, 4, 1].into_iter().enumerate() {
        put32(
            &mut guest.memory,
            SCRATCH + 0x380 + 52 + index as u64 * 4,
            value,
        );
    }
    enqueue_request(&mut guest, queue, SCRATCH + 0x380);
    assert_eq!(guest.com(queue, 4, status, 0, 0, &[]) as u32, S_OK);
    assert_eq!(guest.com(queue, 6, 0, 0, 0, &[]) as u32, S_OK);
    assert_eq!(guest.com(status, 3, 0, 0, 0, &[]), 1);
    assert_eq!(
        guest.com(status, 4, 0, 0, 0, &[]) as u32,
        E_DSTORAGE_DECOMPRESSION_ERROR
    );
    assert_eq!(
        retrieve_error(&mut guest, queue),
        (1, E_DSTORAGE_DECOMPRESSION_ERROR)
    );

    // A live COM object of the wrong type is not reinterpreted as a graphics
    // handle or silently accepted as a resource.
    write_memory_zstd_request(
        &mut guest,
        queue,
        BUFFER_ZSTD,
        SCRATCH + 0x1000,
        SCRATCH + 0x300,
        1,
        device,
        BUFFER_PLAIN.len(),
        0x22,
    );
    put64(&mut guest.memory, SCRATCH + 0x300 + 48, 0);
    put32(
        &mut guest.memory,
        SCRATCH + 0x300 + 56,
        BUFFER_PLAIN.len() as u32,
    );
    enqueue_request(&mut guest, queue, SCRATCH + 0x300);
    assert_eq!(retrieve_error(&mut guest, queue), (1, E_INVALIDARG));

    // The region exceeds the 4x4 mip zero extent and is refused at enqueue.
    write_memory_zstd_request(
        &mut guest,
        queue,
        MIP0_ZSTD,
        SCRATCH + 0x1400,
        SCRATCH + 0x380,
        2,
        texture,
        MIP0_PLAIN.len(),
        0x23,
    );
    put32(&mut guest.memory, SCRATCH + 0x380 + 48, 0);
    for (index, value) in [0, 0, 0, 5, 4, 1].into_iter().enumerate() {
        put32(
            &mut guest.memory,
            SCRATCH + 0x380 + 52 + index as u64 * 4,
            value,
        );
    }
    enqueue_request(&mut guest, queue, SCRATCH + 0x380);
    assert_eq!(retrieve_error(&mut guest, queue), (1, E_INVALIDARG));

    // After the final Release removes the COM object, the same numeric value
    // is a tombstone and must never fall through to the legacy handle path.
    assert_eq!(guest.com(buffer, 2, 0, 0, 0, &[]), 0);
    write_memory_zstd_request(
        &mut guest,
        queue,
        BUFFER_ZSTD,
        SCRATCH + 0x1000,
        SCRATCH + 0x300,
        1,
        buffer,
        BUFFER_PLAIN.len(),
        0x24,
    );
    put64(&mut guest.memory, SCRATCH + 0x300 + 48, 0);
    put32(
        &mut guest.memory,
        SCRATCH + 0x300 + 56,
        BUFFER_PLAIN.len() as u32,
    );
    enqueue_request(&mut guest, queue, SCRATCH + 0x300);
    assert_eq!(retrieve_error(&mut guest, queue), (1, E_INVALIDARG));
}
