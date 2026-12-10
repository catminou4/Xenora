// SPDX-License-Identifier: GPL-3.0-or-later

//! Synthetic DirectSound guest COM adapter. ABI from the public dsound.h
//! interface documentation. All playback and capture are guest-clock driven.

use super::{
    ServicesState,
    events::{self, GuestEvent},
};
use crate::{
    cpu::{CpuState, ExitReason},
    imports::{
        CallbackStart, CallbackStep, CallbackTask, ImportRegistry, ServiceStatus, Win64Args,
    },
    memory::GuestMemory,
    runtime::{Call, ServiceContext},
};
use std::{collections::BTreeMap, sync::Arc};
use xenora_dsound::{
    Buffer, Capture, Error, Listener, LockRegions, Notification, PcmEncoding, PcmFormat,
    STOP_NOTIFICATION,
};
mod effects;
mod spatial;

const MODULE: &str = "xenora_dsound.dll";
const INVALID: u32 = 0x80070057;
const POINTER: u32 = 0x80004003;
const NO_INTERFACE: u32 = 0x80004002;
const NO_AGGREGATION: u32 = 0x80040110;
const OOM: u32 = 0x8007000e;
const INVALID_CALL: u32 = 0x88780032;
const UNSUPPORTED: u32 = 0x80004001;
const ALREADY_INITIALIZED: u32 = 0x88780082;
const CONTROL_UNAVAILABLE: u32 = 0x8878001e;
const MAX_OBJECTS: usize = 256;
const MAX_PCM_BYTES: usize = 64 * 1024 * 1024;
const PRIMARY: u32 = 1;
const CTRL_3D: u32 = 0x10;
const CTRL_FREQUENCY: u32 = 0x20;
const CTRL_PAN: u32 = 0x40;
const CTRL_VOLUME: u32 = 0x80;
const CTRL_NOTIFY: u32 = 0x100;
const CTRL_FX: u32 = 0x200;
type HResult<T> = Result<T, u32>;
type Outcome = Result<u32, ExitReason>;

const fn guid(first: u32, second: u16, third: u16, tail: [u8; 8]) -> [u8; 16] {
    let a = first.to_le_bytes();
    let b = second.to_le_bytes();
    let c = third.to_le_bytes();
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], tail[0], tail[1], tail[2], tail[3],
        tail[4], tail[5], tail[6], tail[7],
    ]
}
const UNKNOWN: [u8; 16] = guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const DEFAULT_RENDER: [u8; 16] = guid(
    0xdef00000,
    0x9c6d,
    0x47ed,
    [0xaa, 0xf1, 0x4d, 0xda, 0x8f, 0x2b, 0x5c, 0x03],
);
const DEFAULT_CAPTURE: [u8; 16] = guid(
    0xdef00001,
    0x9c6d,
    0x47ed,
    [0xaa, 0xf1, 0x4d, 0xda, 0x8f, 0x2b, 0x5c, 0x03],
);
const VOICE_RENDER: [u8; 16] = guid(
    0xdef00002,
    0x9c6d,
    0x47ed,
    [0xaa, 0xf1, 0x4d, 0xda, 0x8f, 0x2b, 0x5c, 0x03],
);
const VOICE_CAPTURE: [u8; 16] = guid(
    0xdef00003,
    0x9c6d,
    0x47ed,
    [0xaa, 0xf1, 0x4d, 0xda, 0x8f, 0x2b, 0x5c, 0x03],
);
// Stable synthetic endpoint identities, exposed by enumeration and GetDeviceID.
const RENDER_ID: [u8; 16] = guid(0x584e4453, 1, 0, [0x80, 0, 0, 0, 0, 0, 0, 1]);
const CAPTURE_ID: [u8; 16] = guid(0x584e4453, 1, 0, [0x80, 0, 0, 0, 0, 0, 0, 2]);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Kind {
    Sound,
    Sound8,
    Buffer,
    Buffer8,
    Listener,
    Spatial,
    Notify,
    Capture,
    CaptureBuffer,
    CaptureBuffer8,
    Duplex,
    Echo,
    Chorus,
    Flanger,
    ParamEq,
    Compressor,
    Gargle,
    Reverb,
}
impl Kind {
    fn iid(self) -> [u8; 16] {
        match self {
            Self::Sound => guid(
                0x279afa83,
                0x4981,
                0x11ce,
                [0xa5, 0x21, 0, 0x20, 0xaf, 0x0b, 0xe5, 0x60],
            ),
            Self::Sound8 => guid(
                0xc50a7e93,
                0xf395,
                0x4834,
                [0x9e, 0xf6, 0x7f, 0xa9, 0x9d, 0xe5, 0x09, 0x66],
            ),
            Self::Buffer => guid(
                0x279afa85,
                0x4981,
                0x11ce,
                [0xa5, 0x21, 0, 0x20, 0xaf, 0x0b, 0xe5, 0x60],
            ),
            Self::Buffer8 => guid(
                0x6825a449,
                0x7524,
                0x4d82,
                [0x92, 0x0f, 0x50, 0xe3, 0x6a, 0xb3, 0xab, 0x1e],
            ),
            Self::Listener => guid(
                0x279afa84,
                0x4981,
                0x11ce,
                [0xa5, 0x21, 0, 0x20, 0xaf, 0x0b, 0xe5, 0x60],
            ),
            Self::Spatial => guid(
                0x279afa86,
                0x4981,
                0x11ce,
                [0xa5, 0x21, 0, 0x20, 0xaf, 0x0b, 0xe5, 0x60],
            ),
            Self::Notify => guid(
                0xb0210783,
                0x89cd,
                0x11d0,
                [0xaf, 0x08, 0, 0xa0, 0xc9, 0x25, 0xcd, 0x16],
            ),
            Self::Capture => guid(
                0xb0210781,
                0x89cd,
                0x11d0,
                [0xaf, 0x08, 0, 0xa0, 0xc9, 0x25, 0xcd, 0x16],
            ),
            Self::CaptureBuffer => guid(
                0xb0210782,
                0x89cd,
                0x11d0,
                [0xaf, 0x08, 0, 0xa0, 0xc9, 0x25, 0xcd, 0x16],
            ),
            Self::CaptureBuffer8 => guid(
                0x00990df4,
                0x0dbb,
                0x4872,
                [0x83, 0x3e, 0x6d, 0x30, 0x3e, 0x80, 0xae, 0xb6],
            ),
            Self::Duplex => guid(
                0xedcb4c7a,
                0xdaab,
                0x4216,
                [0xa4, 0x2e, 0x6c, 0x50, 0x59, 0x6d, 0xdc, 0x1d],
            ),
            _ => effects::iid(self),
        }
    }
    fn names(self) -> (&'static str, &'static [&'static str]) {
        const SOUND: &[&str] = &[
            "CreateSoundBuffer",
            "GetCaps",
            "DuplicateSoundBuffer",
            "SetCooperativeLevel",
            "Compact",
            "GetSpeakerConfig",
            "SetSpeakerConfig",
            "Initialize",
            "VerifyCertification",
        ];
        const BUFFER: &[&str] = &[
            "GetCaps",
            "GetCurrentPosition",
            "GetFormat",
            "GetVolume",
            "GetPan",
            "GetFrequency",
            "GetStatus",
            "Initialize",
            "Lock",
            "Play",
            "SetCurrentPosition",
            "SetFormat",
            "SetVolume",
            "SetPan",
            "SetFrequency",
            "Stop",
            "Unlock",
            "Restore",
            "SetFX",
            "AcquireResources",
            "GetObjectInPath",
        ];
        const CAPTURE_BUFFER: &[&str] = &[
            "GetCaps",
            "GetCurrentPosition",
            "GetFormat",
            "GetStatus",
            "Initialize",
            "Lock",
            "Start",
            "Stop",
            "Unlock",
            "GetObjectInPath",
            "GetFXStatus",
        ];
        match self {
            Self::Sound => ("IDirectSound", &SOUND[..8]),
            Self::Sound8 => ("IDirectSound8", SOUND),
            Self::Buffer => ("IDirectSoundBuffer", &BUFFER[..18]),
            Self::Buffer8 => ("IDirectSoundBuffer8", BUFFER),
            Self::Notify => ("IDirectSoundNotify", &["SetNotificationPositions"]),
            Self::Listener => ("IDirectSound3DListener", spatial::LISTENER_METHODS),
            Self::Spatial => ("IDirectSound3DBuffer", spatial::BUFFER_METHODS),
            Self::Capture => (
                "IDirectSoundCapture",
                &["CreateCaptureBuffer", "GetCaps", "Initialize"],
            ),
            Self::CaptureBuffer => ("IDirectSoundCaptureBuffer", &CAPTURE_BUFFER[..9]),
            Self::CaptureBuffer8 => ("IDirectSoundCaptureBuffer8", CAPTURE_BUFFER),
            Self::Duplex => ("IDirectSoundFullDuplex", &["Initialize"]),
            _ => (
                effects::name(self),
                &["SetAllParameters", "GetAllParameters"],
            ),
        }
    }
    fn all() -> [Self; 18] {
        [
            Self::Sound,
            Self::Sound8,
            Self::Buffer,
            Self::Buffer8,
            Self::Listener,
            Self::Spatial,
            Self::Notify,
            Self::Capture,
            Self::CaptureBuffer,
            Self::CaptureBuffer8,
            Self::Duplex,
            Self::Echo,
            Self::Chorus,
            Self::Flanger,
            Self::ParamEq,
            Self::Compressor,
            Self::Gargle,
            Self::Reverb,
        ]
    }
}

struct Interface {
    root: u64,
    kind: Kind,
}
struct PendingLock {
    regions: LockRegions,
    first: u64,
    second: u64,
}
#[derive(Default)]
struct VoiceClock {
    start: Option<u64>,
    produced: u64,
}
impl VoiceClock {
    fn start(&mut self, now: u64) {
        self.start = Some(now);
        self.produced = 0;
    }
    fn stop(&mut self) {
        self.start = None;
        self.produced = 0;
    }
    /// Elapsed 48 kHz output frames, retaining fractional clock phase across periods.
    fn take(&mut self, end: u64) -> u64 {
        let Some(start) = self.start else {
            return 0;
        };
        let total = (u128::from(end.saturating_sub(start)) * 48_000 / 10_000_000) as u64;
        let frames = total.saturating_sub(self.produced);
        self.produced = total.max(self.produced);
        frames
    }
}
struct Voice {
    buffer: Buffer,
    clock: VoiceClock,
    flags: u32,
    pending: Option<PendingLock>,
    notifications: BTreeMap<u64, GuestEvent>,
}
struct CaptureVoice {
    buffer: Capture,
    clock: VoiceClock,
    format: PcmFormat,
    bytes: usize,
    pending: Option<PendingLock>,
    notifications: BTreeMap<u64, GuestEvent>,
}
struct Device {
    level: u32,
    speaker: u32,
    listener: Listener,
    deferred_listener: Option<Listener>,
}
impl Default for Device {
    fn default() -> Self {
        Self {
            level: 1,
            speaker: 4,
            listener: Listener::default(),
            deferred_listener: None,
        }
    }
}
enum Data {
    Device(Device),
    Voice(Voice),
    CaptureDevice(bool),
    CaptureVoice(CaptureVoice),
    Duplex(Device),
    Effect(usize),
}
struct Object {
    references: u32,
    parent: Option<u64>,
    interfaces: Vec<u64>,
    data: Data,
}
#[derive(Default)]
pub(super) struct DirectSound {
    tables: BTreeMap<Kind, Vec<u64>>,
    interfaces: BTreeMap<u64, Interface>,
    objects: BTreeMap<u64, Object>,
    heap: Option<u64>,
}

fn read_guid(memory: &GuestMemory, address: u64) -> HResult<[u8; 16]> {
    let mut bytes = [0; 16];
    memory
        .read_bytes(address, &mut bytes)
        .map_err(|_| POINTER)?;
    Ok(bytes)
}
fn put64(memory: &mut GuestMemory, address: u64, value: u64) -> HResult<()> {
    memory.write_u64(address, value).map_err(|_| POINTER)
}
fn put32(memory: &mut GuestMemory, address: u64, value: u32) -> HResult<()> {
    memory.write_u32(address, value).map_err(|_| POINTER)
}
fn word(memory: &GuestMemory, address: u64) -> HResult<u32> {
    memory.read_u32(address).map_err(|_| POINTER)
}
fn write(memory: &mut GuestMemory, address: u64, value: &[u8]) -> HResult<()> {
    memory.write_bytes(address, value).map_err(|_| POINTER)
}
fn error(error: Error) -> u32 {
    match error {
        Error::InvalidArgument => INVALID,
        Error::InvalidCall | Error::Busy => INVALID_CALL,
        Error::Limit => OOM,
        Error::Unsupported => UNSUPPORTED,
    }
}
fn result(result: HResult<()>) -> u32 {
    result.err().unwrap_or(0)
}
fn valid_device(memory: &GuestMemory, address: u64, capture: bool) -> HResult<()> {
    if address == 0 {
        return Ok(());
    }
    let id = read_guid(memory, address)?;
    let valid = if capture {
        [DEFAULT_CAPTURE, VOICE_CAPTURE, CAPTURE_ID].contains(&id)
    } else {
        [DEFAULT_RENDER, VOICE_RENDER, RENDER_ID].contains(&id)
    };
    if valid { Ok(()) } else { Err(0x88780078) }
}
fn format(memory: &GuestMemory, address: u64) -> HResult<PcmFormat> {
    let mut bytes = [0; 18];
    memory
        .read_bytes(address, &mut bytes)
        .map_err(|_| POINTER)?;
    let w = |i| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    let rate = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    let avg = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let tag = if w(0) == 0xfffe {
        let mut ext = [0; 22];
        if w(16) < 22 {
            return Err(INVALID);
        }
        memory
            .read_bytes(address.checked_add(18).ok_or(POINTER)?, &mut ext)
            .map_err(|_| POINTER)?;
        if u16::from_le_bytes(ext[..2].try_into().unwrap()) != w(14) {
            return Err(INVALID);
        }
        let mask = u32::from_le_bytes(ext[2..6].try_into().unwrap());
        if !matches!(
            (w(2), mask),
            (1, 0 | 4) | (2, 0 | 3) | (6, 0 | 0x3f | 0x60f)
        ) {
            return Err(INVALID);
        }
        let pcm = guid(1, 0, 0x10, [0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
        let float = guid(3, 0, 0x10, [0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
        if ext[6..] == pcm {
            1
        } else if ext[6..] == float {
            3
        } else {
            return Err(INVALID);
        }
    } else {
        w(0)
    };
    let encoding = match (tag, w(14)) {
        (1, 8) => PcmEncoding::U8,
        (1, 16) => PcmEncoding::I16,
        (1, 24) => PcmEncoding::I24,
        (1, 32) => PcmEncoding::I32,
        (3, 32) => PcmEncoding::F32,
        _ => return Err(INVALID),
    };
    let format = PcmFormat::new(w(2), rate, encoding).map_err(error)?;
    if usize::from(w(12)) != format.block_align()
        || u64::from(avg) != u64::from(rate) * format.block_align() as u64
    {
        return Err(INVALID);
    }
    Ok(format)
}
fn format_bytes(format: PcmFormat) -> [u8; 18] {
    let mut b = [0; 18];
    let (tag, bits) = match format.encoding {
        PcmEncoding::U8 => (1u16, 8u16),
        PcmEncoding::I16 => (1, 16),
        PcmEncoding::I24 => (1, 24),
        PcmEncoding::I32 => (1, 32),
        PcmEncoding::F32 => (3, 32),
    };
    b[..2].copy_from_slice(&tag.to_le_bytes());
    b[2..4].copy_from_slice(&format.channels.to_le_bytes());
    b[4..8].copy_from_slice(&format.sample_rate.to_le_bytes());
    b[8..12].copy_from_slice(&(format.sample_rate * format.block_align() as u32).to_le_bytes());
    b[12..14].copy_from_slice(&(format.block_align() as u16).to_le_bytes());
    b[14..16].copy_from_slice(&bits.to_le_bytes());
    b
}
fn get_format(
    memory: &mut GuestMemory,
    format: PcmFormat,
    output: u64,
    size: u32,
    written: u64,
) -> HResult<()> {
    if output == 0 {
        if written == 0 {
            return Err(INVALID);
        }
        return put32(memory, written, 18);
    }
    if size < 18 {
        return Err(INVALID);
    }
    if written != 0 {
        memory.check_write(written, 4).map_err(|_| POINTER)?;
    }
    write(memory, output, &format_bytes(format))?;
    if written != 0 {
        put32(memory, written, 18)?;
    }
    Ok(())
}
impl DirectSound {
    fn heap(&mut self, memory: &mut GuestMemory) -> HResult<u64> {
        if let Some(heap) = self.heap.filter(|heap| memory.has_heap(*heap)) {
            return Ok(heap);
        }
        let heap = memory.create_private_heap(0).ok_or(OOM)?;
        self.heap = Some(heap);
        Ok(heap)
    }
    fn allocate_interface(
        &mut self,
        memory: &mut GuestMemory,
        kind: Kind,
        root: Option<u64>,
    ) -> HResult<u64> {
        if self.interfaces.len() >= MAX_OBJECTS {
            return Err(OOM);
        }
        let heap = self.heap(memory)?;
        let table = &self.tables[&kind];
        let address = memory
            .map_heap_allocation(heap, (table.len() + 1) * 8)
            .map_err(|_| OOM)?;
        let write_table = (|| {
            put64(memory, address, address + 8)?;
            for (slot, entry) in table.iter().enumerate() {
                put64(memory, address + 8 + slot as u64 * 8, *entry)?;
            }
            Ok(())
        })();
        if let Err(code) = write_table {
            memory.release_heap_allocation(heap, address);
            return Err(code);
        }
        let root = root.unwrap_or(address);
        self.interfaces.insert(address, Interface { root, kind });
        if let Some(object) = self.objects.get_mut(&root) {
            object.interfaces.push(address);
        }
        Ok(address)
    }
    fn create(
        &mut self,
        memory: &mut GuestMemory,
        kind: Kind,
        data: Data,
        parent: Option<u64>,
        output: u64,
    ) -> HResult<u64> {
        put64(memory, output, 0)?;
        let address = self.allocate_interface(memory, kind, None)?;
        if let Err(code) = put64(memory, output, address) {
            self.interfaces.remove(&address);
            memory.release_heap_allocation(self.heap.unwrap(), address);
            return Err(code);
        }
        self.objects.insert(
            address,
            Object {
                references: 1,
                parent,
                interfaces: vec![address],
                data,
            },
        );
        if let Some(parent) = parent {
            self.add_ref(parent);
        }
        Ok(address)
    }
    fn add_ref(&mut self, root: u64) -> u32 {
        let obj = self.objects.get_mut(&root).unwrap();
        obj.references = obj.references.saturating_add(1);
        obj.references
    }
    fn release(&mut self, memory: &mut GuestMemory, root: u64) -> u32 {
        let obj = self.objects.get_mut(&root).unwrap();
        obj.references -= 1;
        let refs = obj.references;
        if refs != 0 {
            return refs;
        }
        let obj = self.objects.remove(&root).unwrap();
        let heap = self.heap.unwrap();
        let pending = match obj.data {
            Data::Voice(v) => v.pending,
            Data::CaptureVoice(v) => v.pending,
            _ => None,
        };
        if let Some(lock) = pending {
            release_lock(memory, heap, &lock);
        }
        for address in obj.interfaces {
            self.interfaces.remove(&address);
            memory.release_heap_allocation(heap, address);
        }
        if let Some(parent) = obj.parent {
            self.release(memory, parent);
        }
        0
    }
    fn query(
        &mut self,
        memory: &mut GuestMemory,
        address: u64,
        iid: [u8; 16],
        output: u64,
    ) -> HResult<()> {
        put64(memory, output, 0)?;
        let iface = &self.interfaces[&address];
        let root = iface.root;
        let kind = iface.kind;

        let root_kind = self.interfaces[&root].kind;
        let target = if iid == UNKNOWN {
            root_kind
        } else if iid == kind.iid() {
            kind
        } else {
            match &self.objects[&root].data {
                Data::Device(_) if iid == Kind::Sound.iid() => Kind::Sound,
                Data::Device(_) if root_kind == Kind::Sound8 && iid == Kind::Sound8.iid() => {
                    Kind::Sound8
                }
                Data::Voice(v) => {
                    if iid == Kind::Buffer.iid() {
                        Kind::Buffer
                    } else if iid == Kind::Buffer8.iid() && root_kind == Kind::Buffer8 {
                        Kind::Buffer8
                    } else if iid == Kind::Notify.iid() && v.flags & CTRL_NOTIFY != 0 {
                        Kind::Notify
                    } else if iid == Kind::Listener.iid()
                        && v.flags & (PRIMARY | CTRL_3D) == PRIMARY | CTRL_3D
                    {
                        Kind::Listener
                    } else if iid == Kind::Spatial.iid()
                        && v.flags & PRIMARY == 0
                        && v.flags & CTRL_3D != 0
                    {
                        Kind::Spatial
                    } else {
                        return Err(NO_INTERFACE);
                    }
                }
                Data::CaptureVoice(_) if iid == Kind::CaptureBuffer.iid() => Kind::CaptureBuffer,
                Data::CaptureVoice(_) if iid == Kind::Notify.iid() => Kind::Notify,
                Data::CaptureVoice(_)
                    if root_kind == Kind::CaptureBuffer8 && iid == Kind::CaptureBuffer8.iid() =>
                {
                    Kind::CaptureBuffer8
                }
                _ => return Err(NO_INTERFACE),
            }
        };
        self.expose(memory, root, target, output)
    }
    fn expose(
        &mut self,
        memory: &mut GuestMemory,
        root: u64,
        kind: Kind,
        output: u64,
    ) -> HResult<()> {
        let address = if let Some(existing) = self.objects[&root].interfaces.iter().find(|p| {
            let iface = &self.interfaces[p];
            iface.kind == kind
        }) {
            *existing
        } else {
            self.allocate_interface(memory, kind, Some(root))?
        };
        put64(memory, output, address)?;
        self.add_ref(root);
        Ok(())
    }
    fn check_capacity(&self, bytes: usize) -> HResult<()> {
        let allocated: usize = self
            .objects
            .values()
            .map(|o| match &o.data {
                Data::Voice(v) => v.buffer.len(),
                Data::CaptureVoice(v) => v.bytes,
                _ => 0,
            })
            .sum();
        if allocated.saturating_add(bytes) > MAX_PCM_BYTES {
            Err(OOM)
        } else {
            Ok(())
        }
    }
    fn create_buffer(
        &mut self,
        memory: &mut GuestMemory,
        root: u64,
        desc: u64,
        output: u64,
        outer: u64,
    ) -> HResult<()> {
        put64(memory, output, 0)?;
        if outer != 0 {
            return Err(NO_AGGREGATION);
        }
        let size = word(memory, desc)?;
        if !matches!(size, 24 | 40) {
            return Err(INVALID);
        }
        memory
            .read_bytes(desc, &mut [0; 40][..size as usize])
            .map_err(|_| POINTER)?;
        let flags = word(memory, desc + 4)?;
        if flags & !0x0007_c3fb != 0 || flags & (CTRL_3D | CTRL_PAN) == CTRL_3D | CTRL_PAN {
            return Err(INVALID);
        }
        if size == 40 && read_guid(memory, desc + 24)? != [0; 16] {
            return Err(UNSUPPORTED);
        }
        let bytes = word(memory, desc + 8)? as usize;
        let wave = memory.read_u64(desc + 16).map_err(|_| POINTER)?;
        if word(memory, desc + 12)? != 0 {
            return Err(INVALID);
        }
        let (format, bytes) = if flags & PRIMARY != 0 {
            if bytes != 0 || wave != 0 || flags & (CTRL_FX | CTRL_NOTIFY | CTRL_FREQUENCY) != 0 {
                return Err(INVALID);
            }
            if self.objects.values().any(|o| {
                o.parent == Some(root) && matches!(&o.data,Data::Voice(v) if v.flags&PRIMARY!=0)
            }) {
                return Err(INVALID_CALL);
            }
            (
                PcmFormat::new(2, 48000, PcmEncoding::I16).map_err(error)?,
                19200,
            )
        } else {
            (format(memory, wave)?, bytes)
        };
        if flags & PRIMARY == 0 && flags & CTRL_3D != 0 && format.channels != 1 {
            return Err(INVALID);
        }
        if bytes < 4 {
            return Err(INVALID);
        }
        if flags & CTRL_FX != 0 && self.interfaces[&root].kind == Kind::Sound {
            return Err(0x887800be);
        }

        self.check_capacity(bytes)?;
        let mut buffer = Buffer::new(format, bytes).map_err(error)?;
        if flags & PRIMARY == 0 && flags & CTRL_3D != 0 {
            buffer
                .set_spatial(Default::default(), false)
                .map_err(error)?;
        }
        let kind = if flags & PRIMARY == 0
            && matches!(self.interfaces[&root].kind, Kind::Sound8 | Kind::Duplex)
        {
            Kind::Buffer8
        } else {
            Kind::Buffer
        };
        self.create(
            memory,
            kind,
            Data::Voice(Voice {
                buffer,
                clock: VoiceClock::default(),
                flags,
                pending: None,
                notifications: BTreeMap::new(),
            }),
            Some(root),
            output,
        )?;
        Ok(())
    }
    fn create_capture_buffer(
        &mut self,
        memory: &mut GuestMemory,
        root: u64,
        desc: u64,
        output: u64,
        outer: u64,
    ) -> HResult<()> {
        put64(memory, output, 0)?;
        if outer != 0 {
            return Err(NO_AGGREGATION);
        }
        let size = word(memory, desc)?;
        if !matches!(size, 24 | 40) {
            return Err(INVALID);
        }
        memory
            .read_bytes(desc, &mut [0; 40][..size as usize])
            .map_err(|_| POINTER)?;
        let bytes = word(memory, desc + 8)? as usize;
        let format = format(memory, memory.read_u64(desc + 16).map_err(|_| POINTER)?)?;
        if word(memory, desc + 12)? != 0 || (size == 40 && word(memory, desc + 24)? != 0) {
            return Err(INVALID);
        }
        let kind = if matches!(
            self.objects[&root].data,
            Data::CaptureDevice(true) | Data::Duplex(_)
        ) {
            Kind::CaptureBuffer8
        } else {
            Kind::CaptureBuffer
        };
        if word(memory, desc + 4)? != 0 {
            return Err(UNSUPPORTED);
        }
        self.check_capacity(bytes)?;
        let buffer = Capture::new(format, bytes).map_err(error)?;
        self.create(
            memory,
            kind,
            Data::CaptureVoice(CaptureVoice {
                buffer,
                clock: VoiceClock::default(),
                format,
                bytes,
                pending: None,
                notifications: BTreeMap::new(),
            }),
            Some(root),
            output,
        )?;
        Ok(())
    }
}
fn create_device(
    context: &mut ServiceContext<'_>,
    device: u64,
    output: u64,
    outer: u64,
    kind: Kind,
    capture: bool,
    modern: bool,
) -> Outcome {
    let operation = (|| {
        put64(context.memory, output, 0)?;
        if outer != 0 {
            return Err(NO_AGGREGATION);
        }
        valid_device(context.memory, device, capture)?;
        let data = if capture {
            Data::CaptureDevice(modern)
        } else {
            Data::Device(Device::default())
        };
        context
            .state
            .dsound
            .lock()
            .unwrap()
            .create(context.memory, kind, data, None, output)?;
        Ok(())
    })();
    Ok(result(operation))
}
pub(crate) fn direct_sound_create(
    c: &mut ServiceContext<'_>,
    device: u64,
    output: u64,
    outer: u64,
) -> Outcome {
    create_device(c, device, output, outer, Kind::Sound, false, false)
}
pub(crate) fn direct_sound_create8(
    c: &mut ServiceContext<'_>,
    device: u64,
    output: u64,
    outer: u64,
) -> Outcome {
    create_device(c, device, output, outer, Kind::Sound8, false, true)
}
pub(crate) fn direct_sound_capture_create(
    c: &mut ServiceContext<'_>,
    device: u64,
    output: u64,
    outer: u64,
) -> Outcome {
    create_device(c, device, output, outer, Kind::Capture, true, false)
}
pub(crate) fn direct_sound_capture_create8(
    c: &mut ServiceContext<'_>,
    device: u64,
    output: u64,
    outer: u64,
) -> Outcome {
    create_device(c, device, output, outer, Kind::Capture, true, true)
}
pub(crate) fn get_device_id(
    context: &mut ServiceContext<'_>,
    source: u64,
    destination: u64,
) -> Outcome {
    Ok(result((|| {
        let id = read_guid(context.memory, source)?;
        let id = match id {
            DEFAULT_RENDER | VOICE_RENDER => RENDER_ID,
            DEFAULT_CAPTURE | VOICE_CAPTURE => CAPTURE_ID,
            _ => id,
        };
        write(context.memory, destination, &id)
    })()))
}

struct Enumeration {
    heap: u64,
    buffer: u64,
    entry: u64,
    context: u64,
    second: bool,
}
impl CallbackTask for Enumeration {
    fn resume(
        &mut self,
        value: u64,
        _: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if value as u32 != 0 && self.second {
            self.second = false;
            return Ok(CallbackStep::Call {
                entry: self.entry,
                args: [
                    self.buffer,
                    self.buffer + 16,
                    self.buffer + 112,
                    self.context,
                ],
            });
        }
        memory.release_heap_allocation(self.heap, self.buffer);
        Ok(CallbackStep::Return(0))
    }
}
fn enumerate(
    memory: &mut GuestMemory,
    entry: u64,
    context: u64,
    wide: bool,
    capture: bool,
) -> Result<CallbackStart, ExitReason> {
    if memory.fetch_instruction_byte(entry).is_err() {
        return Ok(CallbackStart::Return(INVALID.into()));
    }
    let heap = crate::memory::PROCESS_HEAP;
    let Ok(buffer) = memory.map_heap_allocation(heap, 208) else {
        return Ok(CallbackStart::Return(OOM.into()));
    };
    let description = if capture {
        "Xenora synthetic capture"
    } else {
        "Xenora synthetic render"
    };
    let encode = |s: &str| -> Vec<u8> {
        if wide {
            s.encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect()
        } else {
            s.bytes().chain([0]).collect()
        }
    };
    let id = if capture { CAPTURE_ID } else { RENDER_ID };
    let op = (|| {
        write(memory, buffer, &id)?;
        write(memory, buffer + 16, &encode(description))?;
        write(memory, buffer + 112, &encode("dsound.dll"))
    })();
    if let Err(code) = op {
        memory.release_heap_allocation(heap, buffer);
        return Ok(CallbackStart::Return(code.into()));
    }
    Ok(CallbackStart::Call {
        entry,
        args: [0, buffer + 16, buffer + 112, context],
        task: Box::new(Enumeration {
            heap,
            buffer,
            entry,
            context,
            second: true,
        }),
    })
}
macro_rules! enumeration_export {
    ($name:ident,$wide:expr,$capture:expr) => {
        pub(crate) fn $name(
            _: &Arc<ServicesState>,
            memory: &mut GuestMemory,
            _: u64,
            _: u64,
            entry: u64,
            context: u64,
        ) -> Result<CallbackStart, ExitReason> {
            enumerate(memory, entry, context, $wide, $capture)
        }
    };
}
enumeration_export!(direct_sound_enumerate_a, false, false);
enumeration_export!(direct_sound_enumerate_w, true, false);
enumeration_export!(direct_sound_capture_enumerate_a, false, true);
enumeration_export!(direct_sound_capture_enumerate_w, true, true);

#[allow(clippy::too_many_arguments)]
pub(crate) fn direct_sound_full_duplex_create(
    c: &mut ServiceContext<'_>,
    capture: u64,
    render: u64,
    capture_desc: u64,
    render_desc: u64,
    window: u64,
    level: u32,
    output: u64,
    capture_output: u64,
    render_output: u64,
    outer: u64,
) -> Outcome {
    Ok(result((|| {
        let outputs = [output, capture_output, render_output];
        for (i, &address) in outputs.iter().enumerate() {
            c.memory.check_write(address, 8).map_err(|_| POINTER)?;
            if outputs[..i]
                .iter()
                .any(|&other| address.abs_diff(other) < 8)
            {
                return Err(INVALID);
            }
        }
        for address in outputs {
            put64(c.memory, address, 0)?;
        }
        if outer != 0 {
            return Err(NO_AGGREGATION);
        }
        valid_device(c.memory, capture, true)?;
        valid_device(c.memory, render, false)?;
        if window == 0 || !(1..=4).contains(&level) {
            return Err(INVALID);
        }
        let mut ds = c.state.dsound.lock().unwrap();
        if word(c.memory, render_desc.checked_add(4).ok_or(POINTER)?)? & PRIMARY != 0 {
            return Err(INVALID);
        }
        let root = ds.create(
            c.memory,
            Kind::Duplex,
            Data::Duplex(Device {
                level,
                ..Device::default()
            }),
            None,
            output,
        )?;
        let op = (|| {
            ds.create_capture_buffer(c.memory, root, capture_desc, capture_output, 0)?;
            ds.create_buffer(c.memory, root, render_desc, render_output, 0)
        })();
        if op.is_err() {
            let children: Vec<_> = ds
                .objects
                .iter()
                .filter_map(|(&address, o)| (o.parent == Some(root)).then_some(address))
                .collect();
            for address in children {
                ds.release(c.memory, address);
            }
            ds.release(c.memory, root);
            for address in outputs {
                put64(c.memory, address, 0)?;
            }
        }
        op
    })()))
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn direct_sound_full_duplex_create8(
    c: &mut ServiceContext<'_>,
    capture: u64,
    render: u64,
    capture_desc: u64,
    render_desc: u64,
    window: u64,
    level: u32,
    output: u64,
    capture_output: u64,
    render_output: u64,
    outer: u64,
) -> Outcome {
    direct_sound_full_duplex_create(
        c,
        capture,
        render,
        capture_desc,
        render_desc,
        window,
        level,
        output,
        capture_output,
        render_output,
        outer,
    )
}
fn release_lock(memory: &mut GuestMemory, heap: u64, lock: &PendingLock) {
    memory.release_heap_allocation(heap, lock.first);
    if lock.second != 0 {
        memory.release_heap_allocation(heap, lock.second);
    }
}
fn create_lock(
    memory: &mut GuestMemory,
    heap: u64,
    regions: &LockRegions,
    args: &Win64Args,
) -> HResult<(u64, u64)> {
    let out1 = args.get(3, memory).map_err(|_| POINTER)?;
    let count1 = args.get(4, memory).map_err(|_| POINTER)?;
    let out2 = args.get(5, memory).map_err(|_| POINTER)?;
    let count2 = args.get(6, memory).map_err(|_| POINTER)?;
    memory.check_write(out1, 8).map_err(|_| POINTER)?;
    memory.check_write(count1, 4).map_err(|_| POINTER)?;
    if out2 != 0 {
        memory.check_write(out2, 8).map_err(|_| POINTER)?;
    }
    if count2 != 0 {
        memory.check_write(count2, 4).map_err(|_| POINTER)?;
    }
    if !regions.second.is_empty() && (out2 == 0 || count2 == 0) {
        return Err(INVALID);
    }
    if (out2 == 0) != (count2 == 0) {
        return Err(INVALID);
    }
    let outputs = [(out1, 8), (count1, 4), (out2, 8), (count2, 4)];
    for (i, &(address, size)) in outputs.iter().enumerate().filter(|(_, p)| p.0 != 0) {
        if outputs[..i].iter().any(|&(other, other_size)| {
            other != 0
                && address < other.saturating_add(other_size)
                && other < address.saturating_add(size)
        }) {
            return Err(INVALID);
        }
    }

    let first = memory
        .map_heap_allocation(heap, regions.first.len())
        .map_err(|_| OOM)?;
    let mut second = 0;
    let write_regions = (|| {
        if !regions.second.is_empty() {
            second = memory
                .map_heap_allocation(heap, regions.second.len())
                .map_err(|_| OOM)?;
            write(memory, second, &regions.second)?;
        }
        write(memory, first, &regions.first)?;
        put64(memory, out1, first)?;
        put32(memory, count1, regions.first.len() as u32)?;
        if out2 != 0 {
            put64(memory, out2, second)?;
            put32(memory, count2, regions.second.len() as u32)?;
        }
        Ok(())
    })();
    if let Err(code) = write_regions {
        memory.release_heap_allocation(heap, first);
        if second != 0 {
            memory.release_heap_allocation(heap, second);
        }
        return Err(code);
    }
    Ok((first, second))
}
fn lock_offsets(
    a: &Win64Args,
    memory: &GuestMemory,
    size: usize,
    write_cursor: usize,
    capture: bool,
) -> HResult<(usize, usize)> {
    let flags = a.get(7, memory).map_err(|_| POINTER)? as u32;
    let allowed = if capture { 1 } else { 3 };
    if flags & !allowed != 0 {
        return Err(INVALID);
    }
    let entire = if capture {
        flags & 1 != 0
    } else {
        flags & 2 != 0
    };
    let offset = if entire {
        0
    } else if !capture && flags & 1 != 0 {
        write_cursor
    } else {
        a.rdx as u32 as usize
    };
    let len = if entire { size } else { a.r8 as u32 as usize };
    Ok((offset, len))
}
fn unlock_regions(
    a: &Win64Args,
    memory: &GuestMemory,
    pending: &PendingLock,
    render: bool,
) -> HResult<LockRegions> {
    let second_len = a.get(4, memory).map_err(|_| POINTER)? as u32 as usize;
    if a.rdx != pending.first
        || a.r8 as u32 as usize != pending.regions.first.len()
        || a.r9 != pending.second
        || second_len != pending.regions.second.len()
    {
        return Err(INVALID);
    }
    let mut regions = pending.regions.clone();
    if render {
        memory
            .read_bytes(pending.first, &mut regions.first)
            .map_err(|_| POINTER)?;
        if pending.second != 0 {
            memory
                .read_bytes(pending.second, &mut regions.second)
                .map_err(|_| POINTER)?;
        }
    }
    Ok(regions)
}
fn positions(
    memory: &mut GuestMemory,
    first: u64,
    second: u64,
    cursors: (usize, usize),
) -> HResult<()> {
    if first == 0 && second == 0 {
        return Err(INVALID);
    }
    if first != 0 && second != 0 {
        memory.check_write(second, 4).map_err(|_| POINTER)?;
    }
    if first != 0 {
        put32(memory, first, cursors.0 as u32)?;
    }
    if second != 0 {
        put32(memory, second, cursors.1 as u32)?;
    }
    Ok(())
}
fn caps(memory: &mut GuestMemory, address: u64, size: u32, fields: &[(usize, u32)]) -> HResult<()> {
    if word(memory, address)? != size {
        return Err(INVALID);
    }
    let mut b = vec![0; size as usize];
    b[..4].copy_from_slice(&size.to_le_bytes());
    for &(offset, value) in fields {
        b[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    write(memory, address, &b)
}
fn notifications(
    state: &ServicesState,
    memory: &GuestMemory,
    a: &Win64Args,
) -> HResult<(Vec<Notification>, BTreeMap<u64, GuestEvent>)> {
    let count = a.rdx as u32 as usize;
    if count > xenora_dsound::MAX_NOTIFICATIONS {
        return Err(INVALID);
    }
    let mut entries = Vec::with_capacity(count);
    let mut handles = BTreeMap::new();
    for index in 0..count {
        let ptr = a.r8.checked_add(index as u64 * 16).ok_or(POINTER)?;
        let offset = word(memory, ptr)?;
        let event = memory
            .read_u64(ptr.checked_add(8).ok_or(POINTER)?)
            .map_err(|_| POINTER)?;
        let resolved = events::resolve_event_handle(state, event).map_err(|_| INVALID)?;
        if !resolved.can_modify() {
            return Err(INVALID);
        }
        handles.insert(event, resolved);
        entries.push(Notification {
            offset: if offset == u32::MAX {
                STOP_NOTIFICATION
            } else {
                offset as usize
            },
            event,
        });
    }
    Ok((entries, handles))
}
fn signal(state: &ServicesState, entries: Vec<u64>, events: &BTreeMap<u64, GuestEvent>) {
    for event in entries {
        if let Some(event) = events.get(&event) {
            event.signal(&state.hooks);
        }
    }
}
fn require(flag: u32, flags: u32) -> HResult<()> {
    if flag & flags != 0 {
        Ok(())
    } else {
        Err(CONTROL_UNAVAILABLE)
    }
}
impl DirectSound {
    fn call(
        &mut self,
        state: &ServicesState,
        memory: &mut GuestMemory,
        cpu: &CpuState,
        a: &Win64Args,
        kind: Kind,
        slot: usize,
    ) -> HResult<u32> {
        let iface = self
            .interfaces
            .get(&a.rcx)
            .filter(|i| i.kind == kind)
            .ok_or(INVALID)?;
        let root = iface.root;

        match slot {
            0 => {
                let iid = read_guid(memory, a.rdx)?;
                self.query(memory, a.rcx, iid, a.r8)?;
                return Ok(0);
            }
            1 => return Ok(self.add_ref(root)),
            2 => return Ok(self.release(memory, root)),
            _ => {}
        }
        let op = match kind {
            Kind::Sound | Kind::Sound8 => self.device_method(memory, a, root, slot),
            Kind::Buffer | Kind::Buffer8 => self.buffer_method(state, memory, a, root, slot),
            Kind::Capture => match slot {
                3 => self.create_capture_buffer(memory, root, a.rdx, a.r8, a.r9),
                4 => caps(memory, a.rdx, 16, &[(4, 0), (8, 0x000fffff), (12, 2)]),
                5 => Err(ALREADY_INITIALIZED),
                _ => Err(UNSUPPORTED),
            },
            Kind::CaptureBuffer | Kind::CaptureBuffer8 => {
                self.capture_method(state, memory, a, root, slot)
            }
            Kind::Notify => {
                let (entries, handles) = notifications(state, memory, a)?;
                match &mut self.objects.get_mut(&root).unwrap().data {
                    Data::Voice(v) => {
                        v.buffer.set_notifications(entries).map_err(error)?;
                        v.notifications = handles;
                        Ok(())
                    }
                    Data::CaptureVoice(v) => {
                        v.buffer.set_notifications(entries).map_err(error)?;
                        v.notifications = handles;
                        Ok(())
                    }
                    _ => Err(INVALID),
                }
            }
            Kind::Listener | Kind::Spatial => {
                spatial::method(self, memory, cpu, a, root, kind, slot)
            }
            Kind::Duplex => Err(ALREADY_INITIALIZED),
            _ => effects::method(self, memory, a, root, kind, slot),
        };
        op?;
        Ok(0)
    }
    fn device_method(
        &mut self,
        memory: &mut GuestMemory,
        a: &Win64Args,
        root: u64,
        slot: usize,
    ) -> HResult<()> {
        if slot == 3 {
            return self.create_buffer(memory, root, a.rdx, a.r8, a.r9);
        }
        if slot == 5 {
            put64(memory, a.r8, 0)?;
            let source = self
                .interfaces
                .get(&a.rdx)
                .filter(|i| matches!(i.kind, Kind::Buffer | Kind::Buffer8))
                .ok_or(INVALID)?
                .root;
            let source = self.objects.get(&source).ok_or(INVALID)?;
            if source.parent != Some(root) {
                return Err(INVALID);
            }
            let Data::Voice(v) = &source.data else {
                return Err(INVALID);
            };
            if v.flags & (PRIMARY | CTRL_FX) != 0 {
                return Err(INVALID_CALL);
            }
            self.check_capacity(v.buffer.len())?;
            let buffer = v.buffer.duplicate();
            let flags = v.flags;
            let kind = if self.interfaces[&root].kind == Kind::Sound8 {
                Kind::Buffer8
            } else {
                Kind::Buffer
            };
            self.create(
                memory,
                kind,
                Data::Voice(Voice {
                    buffer,
                    clock: VoiceClock::default(),
                    flags,
                    pending: None,
                    notifications: BTreeMap::new(),
                }),
                Some(root),
                a.r8,
            )?;
            return Ok(());
        }
        if slot == 6
            && a.r8 as u32 == 4
            && self.objects.values().any(|o| {
                o.parent == Some(root)
                    && matches!(&o.data,Data::Voice(v) if v.flags&PRIMARY==0&&v.buffer.is_playing())
            })
        {
            return Err(INVALID_CALL);
        }
        let Data::Device(device) = &mut self.objects.get_mut(&root).unwrap().data else {
            return Err(INVALID);
        };
        match slot {
            4 => caps(
                memory,
                a.rdx,
                96,
                &[(4, 0xf3f), (8, 100), (12, 200000), (16, 1)],
            ),
            6 => {
                let level = a.r8 as u32;
                if a.rdx == 0 || !(1..=4).contains(&level) {
                    return Err(INVALID);
                }
                device.level = level;
                Ok(())
            }
            7 => {
                if device.level >= 2 {
                    Ok(())
                } else {
                    Err(0x88780046)
                }
            }
            8 => put32(memory, a.rdx, device.speaker),
            9 => {
                if !(1..=9).contains(&(a.rdx as u32 & 0xff)) {
                    return Err(INVALID);
                }
                device.speaker = a.rdx as u32;
                Ok(())
            }
            10 => Err(ALREADY_INITIALIZED),
            11 => put32(memory, a.rdx, 0),
            _ => Err(UNSUPPORTED),
        }
    }
    fn buffer_method(
        &mut self,
        state: &ServicesState,
        memory: &mut GuestMemory,
        a: &Win64Args,
        root: u64,
        slot: usize,
    ) -> HResult<()> {
        let heap = self.heap.unwrap();
        let parent = self.objects[&root].parent;
        let level = parent
            .and_then(|p| match &self.objects[&p].data {
                Data::Device(d) | Data::Duplex(d) => Some(d.level),
                _ => None,
            })
            .unwrap_or(1);
        if slot == 23 {
            return effects::get_object(self, memory, a, root);
        }
        if slot == 21
            && self
                .objects
                .values()
                .any(|o| o.parent == Some(root) && matches!(o.data, Data::Effect(_)))
        {
            return Err(INVALID_CALL);
        }
        let Data::Voice(v) = &mut self.objects.get_mut(&root).unwrap().data else {
            return Err(INVALID);
        };
        let b = &mut v.buffer;
        match slot {
            3 => caps(memory, a.rdx, 20, &[(4, v.flags), (8, b.len() as u32)]),
            4 => positions(memory, a.rdx, a.r8, b.cursors()),
            5 => get_format(memory, b.format(), a.rdx, a.r8 as u32, a.r9),
            6 => {
                require(CTRL_VOLUME, v.flags)?;
                put32(memory, a.rdx, b.volume() as u32)
            }
            7 => {
                require(CTRL_PAN, v.flags)?;
                put32(memory, a.rdx, b.pan() as u32)
            }
            8 => {
                require(CTRL_FREQUENCY, v.flags)?;
                put32(memory, a.rdx, b.frequency())
            }
            9 => put32(
                memory,
                a.rdx,
                u32::from(b.is_playing()) | if b.is_looping() { 4 } else { 0 },
            ),
            10 => Err(ALREADY_INITIALIZED),
            11 => {
                if v.flags & PRIMARY != 0 && level != 4 {
                    return Err(0x88780046);
                }
                if v.pending.is_some() {
                    return Err(INVALID_CALL);
                }
                let (offset, len) = lock_offsets(a, memory, b.len(), b.cursors().1, false)?;
                let regions = b.lock(offset, len).map_err(error)?;
                match create_lock(memory, heap, &regions, a) {
                    Ok((first, second)) => {
                        v.pending = Some(PendingLock {
                            regions,
                            first,
                            second,
                        });
                        Ok(())
                    }
                    Err(code) => {
                        b.unlock(regions).map_err(error)?;
                        Err(code)
                    }
                }
            }
            12 => {
                if level == 4 && v.flags & PRIMARY == 0 {
                    return Err(INVALID_CALL);
                }
                let flags = a.r9 as u32;
                if a.rdx as u32 != 0
                    || flags & !5 != 0
                    || (v.flags & PRIMARY != 0 && flags & 1 == 0)
                {
                    return Err(INVALID);
                }
                if !b.is_playing() {
                    v.clock.start(state.clock.performance_count());
                }
                b.play(flags & 1 != 0);
                Ok(())
            }
            13 => {
                if v.flags & PRIMARY != 0 {
                    Err(INVALID_CALL)
                } else {
                    b.set_position(a.rdx as u32 as usize).map_err(error)
                }
            }
            14 => {
                if v.flags & PRIMARY == 0 || level < 2 || v.pending.is_some() || b.is_playing() {
                    return Err(INVALID_CALL);
                }
                let format = format(memory, a.rdx)?;
                let mut replacement = Buffer::new(
                    format,
                    format.sample_rate as usize / 10 * format.block_align(),
                )
                .map_err(error)?;
                replacement.set_volume(b.volume()).map_err(error)?;
                replacement.set_pan(b.pan()).map_err(error)?;
                *b = replacement;
                Ok(())
            }
            15 => {
                require(CTRL_VOLUME, v.flags)?;
                b.set_volume(a.rdx as i32).map_err(error)
            }
            16 => {
                require(CTRL_PAN, v.flags)?;
                b.set_pan(a.rdx as i32).map_err(error)
            }
            17 => {
                require(CTRL_FREQUENCY, v.flags)?;
                b.set_frequency(a.rdx as u32).map_err(error)
            }
            18 => {
                b.stop();
                v.clock.stop();
                signal(state, b.drain_notifications(), &v.notifications);
                Ok(())
            }
            19 => {
                let pending = v.pending.as_ref().ok_or(INVALID_CALL)?;
                let regions = unlock_regions(a, memory, pending, true)?;
                b.unlock(regions).map_err(error)?;
                let pending = v.pending.take().unwrap();
                release_lock(memory, heap, &pending);
                Ok(())
            }
            20 => Ok(()),
            21 => {
                require(CTRL_FX, v.flags)?;
                effects::set_fx(memory, a, b)
            }
            22 => {
                require(CTRL_FX, v.flags)?;
                let count = a.r8 as u32 as usize;
                if count != b.effects().len() || a.rdx as u32 & !4 != 0 {
                    return Err(INVALID);
                }
                for i in 0..count {
                    put32(memory, a.r9.checked_add(i as u64 * 4).ok_or(POINTER)?, 2)?;
                }
                Ok(())
            }
            _ => Err(UNSUPPORTED),
        }
    }
    fn capture_method(
        &mut self,
        state: &ServicesState,
        memory: &mut GuestMemory,
        a: &Win64Args,
        root: u64,
        slot: usize,
    ) -> HResult<()> {
        let heap = self.heap.unwrap();
        let Data::CaptureVoice(v) = &mut self.objects.get_mut(&root).unwrap().data else {
            return Err(INVALID);
        };
        let b = &mut v.buffer;
        match slot {
            3 => caps(memory, a.rdx, 16, &[(8, v.bytes as u32)]),
            4 => positions(memory, a.rdx, a.r8, b.cursors()),
            5 => get_format(memory, v.format, a.rdx, a.r8 as u32, a.r9),
            6 => put32(
                memory,
                a.rdx,
                u32::from(b.is_capturing()) | if b.is_looping() { 2 } else { 0 },
            ),
            7 => Err(ALREADY_INITIALIZED),
            8 => {
                if v.pending.is_some() {
                    return Err(INVALID_CALL);
                }
                let (offset, len) = lock_offsets(a, memory, b.len(), b.cursors().1, true)?;
                let regions = b.lock(offset, len).map_err(error)?;
                match create_lock(memory, heap, &regions, a) {
                    Ok((first, second)) => {
                        v.pending = Some(PendingLock {
                            regions,
                            first,
                            second,
                        });
                        Ok(())
                    }
                    Err(code) => {
                        b.unlock(regions).map_err(error)?;
                        Err(code)
                    }
                }
            }
            9 => {
                let flags = a.rdx as u32;
                if flags & !1 != 0 {
                    return Err(INVALID);
                }
                if !b.is_capturing() {
                    v.clock.start(state.clock.performance_count());
                }
                b.start(flags & 1 != 0);
                Ok(())
            }
            10 => {
                b.stop();
                v.clock.stop();
                signal(state, b.drain_notifications(), &v.notifications);
                Ok(())
            }
            11 => {
                let pending = v.pending.as_ref().ok_or(INVALID_CALL)?;
                let regions = unlock_regions(a, memory, pending, false)?;
                b.unlock(regions).map_err(error)?;
                let pending = v.pending.take().unwrap();
                release_lock(memory, heap, &pending);
                Ok(())
            }
            12 => {
                let output = a.get(4, memory).map_err(|_| POINTER)?;
                put64(memory, output, 0)?;
                Err(NO_INTERFACE)
            }
            13 => {
                if a.rdx as u32 == 0 {
                    Ok(())
                } else {
                    Err(INVALID)
                }
            }
            _ => Err(UNSUPPORTED),
        }
    }
}
pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    for kind in Kind::all() {
        let (name, methods) = kind.names();
        let mut table = Vec::new();
        for (slot, method) in ["QueryInterface", "AddRef", "Release"]
            .into_iter()
            .chain(methods.iter().copied())
            .enumerate()
        {
            let symbol = format!("{name}.{method}");
            let owned = Arc::clone(state);
            registry.register_with_status(
                MODULE,
                &symbol,
                ServiceStatus::Partial,
                move |args, cpu, memory| {
                    Ok(owned
                        .dsound
                        .lock()
                        .unwrap()
                        .call(&owned, memory, cpu, args, kind, slot)
                        .unwrap_or_else(|code| code)
                        .into())
                },
            );
            let index = registry.service_index(MODULE, &symbol).unwrap();
            table.push(registry.dynamic_trampolines().expose(index));
        }
        state.dsound.lock().unwrap().tables.insert(kind, table);
    }
}
impl ServicesState {
    pub fn has_started_dsound(&self) -> bool {
        self.dsound
            .lock()
            .unwrap()
            .objects
            .values()
            .any(|object| match &object.data {
                Data::Voice(v) => v.buffer.is_playing(),
                Data::CaptureVoice(v) => v.buffer.is_capturing(),
                _ => false,
            })
    }
    pub(crate) fn drain_dsound_pcm(&self, frames: usize, period_end: u64) -> Vec<f32> {
        let mut ds = self.dsound.lock().unwrap();
        let listeners: BTreeMap<_, _> = ds
            .objects
            .iter()
            .filter_map(|(&root, object)| match &object.data {
                Data::Device(d) | Data::Duplex(d) => Some((root, d.listener)),
                _ => None,
            })
            .collect();
        let mut mix = vec![0.0; frames * 2];
        for object in ds.objects.values_mut() {
            if let Data::Voice(v) = &mut object.data {
                let listener = object
                    .parent
                    .and_then(|p| listeners.get(&p))
                    .copied()
                    .unwrap_or_default();
                let count = v.clock.take(period_end).min(frames as u64) as usize;
                if count != 0 {
                    v.buffer
                        .mix(&mut mix[(frames - count) * 2..], &listener)
                        .expect("validated DirectSound mixer inputs");
                }
                if !v.buffer.is_playing() {
                    v.clock.stop();
                }
                signal(self, v.buffer.drain_notifications(), &v.notifications);
            }
        }
        mix
    }
    pub(crate) fn complete_dsound_period(&self, mix: &[f32], period_end: u64) {
        let mut ds = self.dsound.lock().unwrap();
        let frames: Vec<_> = mix
            .as_chunks::<2>()
            .0
            .iter()
            .map(|s| [s[0].clamp(-1.0, 1.0), s[1].clamp(-1.0, 1.0)])
            .collect();
        for object in ds.objects.values_mut() {
            if let Data::CaptureVoice(v) = &mut object.data {
                let count = v.clock.take(period_end).min(frames.len() as u64) as usize;
                if count != 0 {
                    v.buffer
                        .feed(&frames[frames.len() - count..])
                        .expect("finite synthetic capture frames");
                }
                if !v.buffer.is_capturing() {
                    v.clock.stop();
                }
                signal(self, v.buffer.drain_notifications(), &v.notifications);
            }
        }
    }
    /// Account for elapsed missed periods without synthesizing discarded DSP samples.
    /// Voices retain exact fixed-point cursor progress and notification crossings.
    pub(crate) fn skip_dsound_periods(&self, periods: u64, first_end: u64) {
        if periods == 0 {
            return;
        }
        let end = first_end.saturating_add(periods.saturating_sub(1).saturating_mul(100_000));
        let mut ds = self.dsound.lock().unwrap();
        let listeners: BTreeMap<_, _> = ds
            .objects
            .iter()
            .filter_map(|(&root, o)| match &o.data {
                Data::Device(d) | Data::Duplex(d) => Some((root, d.listener)),
                _ => None,
            })
            .collect();
        for object in ds.objects.values_mut() {
            match &mut object.data {
                Data::Voice(v) => {
                    let listener = object
                        .parent
                        .and_then(|parent| listeners.get(&parent))
                        .copied()
                        .unwrap_or_default();
                    v.buffer
                        .skip(v.clock.take(end), &listener)
                        .expect("validated DirectSound clock inputs");
                    if !v.buffer.is_playing() {
                        v.clock.stop();
                    }
                    signal(self, v.buffer.drain_notifications(), &v.notifications);
                }
                Data::CaptureVoice(v) => {
                    v.buffer.skip(v.clock.take(end));
                    if !v.buffer.is_capturing() {
                        v.clock.stop();
                    }
                    signal(self, v.buffer.drain_notifications(), &v.notifications);
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryPermissions;

    fn model() -> (DirectSound, GuestMemory) {
        let ds = DirectSound {
            tables: Kind::all()
                .into_iter()
                .map(|kind| (kind, vec![0; kind.names().1.len() + 3]))
                .collect(),
            ..Default::default()
        };
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x10000, 0x1000, MemoryPermissions::READ_WRITE)
            .unwrap();
        (ds, memory)
    }

    #[test]
    fn voice_clock_retains_partial_period_phase() {
        let mut clock = VoiceClock::default();
        clock.start(50_001);
        assert_eq!(clock.take(100_000), 239);
        assert_eq!(clock.take(200_000), 480);
        assert_eq!(clock.take(300_000), 480);
        clock.stop();
        assert_eq!(clock.take(400_000), 0);
        clock.start(400_000);
        assert_eq!(clock.take(500_000), 480);
    }

    #[test]
    fn interface_identity_and_parent_lifetime() {
        let (mut ds, mut memory) = model();
        let output = 0x10000;
        let device = ds
            .create(
                &mut memory,
                Kind::Sound8,
                Data::Device(Device::default()),
                None,
                output,
            )
            .unwrap();
        ds.query(&mut memory, device, Kind::Sound.iid(), output)
            .unwrap();
        let alias = memory.read_u64(output).unwrap();
        assert_ne!(alias, device);
        ds.query(&mut memory, alias, UNKNOWN, output).unwrap();
        assert_eq!(memory.read_u64(output).unwrap(), device);
        assert_eq!(ds.release(&mut memory, device), 2);
        assert_eq!(ds.release(&mut memory, device), 1);
        assert_eq!(ds.release(&mut memory, device), 0);
        assert!(ds.interfaces.is_empty());
    }

    #[test]
    fn write_primary_mode_refuses_secondary_play() {
        let (mut ds, mut memory) = model();
        let state = ServicesState::new(Arc::new(super::super::MockClock::new(0)));
        let output = 0x10000;
        let parent = ds
            .create(
                &mut memory,
                Kind::Sound8,
                Data::Device(Device {
                    level: 4,
                    ..Device::default()
                }),
                None,
                output,
            )
            .unwrap();
        let buffer = Buffer::new(PcmFormat::new(1, 48000, PcmEncoding::I16).unwrap(), 16).unwrap();
        let child = ds
            .create(
                &mut memory,
                Kind::Buffer8,
                Data::Voice(Voice {
                    buffer,
                    flags: 0,
                    clock: VoiceClock::default(),
                    pending: None,
                    notifications: BTreeMap::new(),
                }),
                Some(parent),
                output,
            )
            .unwrap();
        let args = Win64Args {
            rcx: child,
            rdx: 0,
            r8: 0,
            r9: 1,
            rsp: 0,
        };
        assert_eq!(
            ds.buffer_method(&state, &mut memory, &args, child, 12),
            Err(INVALID_CALL)
        );
        assert!(matches!(&ds.objects[&child].data,Data::Voice(v) if !v.buffer.is_playing()));
    }

    #[test]
    fn deterministic_malformed_audio_descriptors() {
        let (mut ds, mut memory) = model();
        let output = 0x10000;
        let render = ds
            .create(
                &mut memory,
                Kind::Sound8,
                Data::Device(Device::default()),
                None,
                output,
            )
            .unwrap();
        let capture = ds
            .create(
                &mut memory,
                Kind::Capture,
                Data::CaptureDevice(true),
                None,
                output,
            )
            .unwrap();
        let descriptor = 0x10200;
        let wave = 0x10300;
        let mut seed = 0x73f1_89b4_u32;
        for index in 0..10_000 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let mut format = [0_u8; 18];
            format[..2].copy_from_slice(&1_u16.to_le_bytes());
            format[2..4].copy_from_slice(&1_u16.to_le_bytes());
            format[4..8].copy_from_slice(&48_000_u32.to_le_bytes());
            format[8..12].copy_from_slice(&96_000_u32.to_le_bytes());
            format[12..14].copy_from_slice(&2_u16.to_le_bytes());
            format[14..16].copy_from_slice(&16_u16.to_le_bytes());
            let mut desc = [0_u8; 40];
            desc[..4].copy_from_slice(&40_u32.to_le_bytes());
            desc[8..12].copy_from_slice(&64_u32.to_le_bytes());
            desc[16..24].copy_from_slice(&u64::to_le_bytes(wave));
            match index % 9 {
                0 => {} // valid control, including object allocation and release
                1 => desc[..4].copy_from_slice(&seed.to_le_bytes()),
                2 => desc[4..8].copy_from_slice(&seed.to_le_bytes()),
                3 => desc[8..12].copy_from_slice(&seed.to_le_bytes()),
                4 => desc[12..16].copy_from_slice(&seed.to_le_bytes()),
                5 => desc[16..24].copy_from_slice(&u64::from(seed).to_le_bytes()),
                6 => format[..2].copy_from_slice(&(seed as u16).to_le_bytes()),
                7 => format[2..4].copy_from_slice(&(seed as u16).to_le_bytes()),
                _ => format[4..8].copy_from_slice(&seed.to_le_bytes()),
            }
            memory.write_bytes(descriptor, &desc).unwrap();
            memory.write_bytes(wave, &format).unwrap();
            let result = if index % 2 == 0 {
                ds.create_buffer(&mut memory, render, descriptor, output, 0)
            } else {
                ds.create_capture_buffer(&mut memory, capture, descriptor, output, 0)
            };
            let pointer = memory.read_u64(output).unwrap();
            if result.is_ok() {
                assert_ne!(pointer, 0);
                assert_eq!(ds.release(&mut memory, pointer), 0);
            } else {
                assert_eq!(pointer, 0);
                assert_ne!(index % 9, 0, "valid control rejected: {result:?}");
            }
            assert_eq!(ds.objects.len(), 2);
        }
    }

    #[test]
    fn wrap_lock_preserves_exact_guest_region_lengths_and_retries() {
        let (mut ds, mut memory) = model();
        let heap = ds.heap(&mut memory).unwrap();
        let mut buffer =
            Buffer::new(PcmFormat::new(1, 48000, PcmEncoding::I16).unwrap(), 16).unwrap();
        let regions = buffer.lock(14, 6).unwrap();
        let mut args = Win64Args {
            rcx: 0,
            rdx: 14,
            r8: 6,
            r9: 0x10000,
            rsp: 0x10100,
        };
        for (index, value) in [(4, 0x10008), (5, 0x10010), (6, 0x10018)] {
            memory
                .write_u64(args.rsp + 40 + (index - 4) * 8, value)
                .unwrap();
        }
        let (first, second) = create_lock(&mut memory, heap, &regions, &args).unwrap();
        assert_eq!(memory.read_u32(0x10008).unwrap(), 2);
        assert_eq!(memory.read_u32(0x10018).unwrap(), 4);
        memory.write_bytes(first, &[1, 2]).unwrap();
        memory.write_bytes(second, &[3, 4, 5, 6]).unwrap();
        let pending = PendingLock {
            regions,
            first,
            second,
        };
        args.rdx = first;
        args.r8 = 1;
        args.r9 = second;
        memory.write_u64(args.rsp + 40, 4).unwrap();
        assert_eq!(
            unlock_regions(&args, &memory, &pending, true).unwrap_err(),
            INVALID
        );
        args.r8 = 2;
        buffer
            .unlock(unlock_regions(&args, &memory, &pending, true).unwrap())
            .unwrap();
        release_lock(&mut memory, heap, &pending);
        let check = buffer.lock(14, 6).unwrap();
        assert_eq!(check.first, [1, 2]);
        assert_eq!(check.second, [3, 4, 5, 6]);
    }
}
