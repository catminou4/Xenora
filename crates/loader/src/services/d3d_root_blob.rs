// SPDX-License-Identifier: GPL-3.0-or-later
//! Public desktop D3D12 serializer subset. Root signatures only, no shader signing.
//! Format references: LLVM DXContainer documentation, RFC 1321 compression,
//! and Microsoft's public DxilHash retail padding format.
use crate::cpu::ExitReason;
use crate::imports::{ImportRegistry, ServiceStatus};
use crate::memory::{GuestMemory, PROCESS_HEAP};
use crate::root_signature_codec::RootSignature;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
const DLL: &str = "d3d12.dll";
const PRIV: &str = "xenora_d3d_blob.dll";
const POINTER: u64 = 0x80004003;
const INVALID: u64 = 0x80070057;
const OOM: u64 = 0x8007000e;
const NOINTERFACE: u64 = 0x80004002;
const LIMIT: ExitReason = ExitReason::IllegalInstruction(0xfe);
const IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const IBLOB: [u8; 16] = [
    0x08, 0xfb, 0xa5, 0x8b, 0x95, 0x51, 0xe2, 0x40, 0xac, 0x58, 0x0d, 0x98, 0x9c, 0x3a, 0x01, 0x02,
];
const VERSIONED_DESERIALIZER: [u8; 16] = [
    0x67, 0xce, 0x91, 0x7f, 0x0c, 0x09, 0xb7, 0x4b, 0xb7, 0x8e, 0xed, 0x8f, 0xf2, 0xe3, 0x1d, 0xa0,
];
const DESCRIPTOR_ALLOCATION: u64 = 16 * 1024;
const DESCRIPTOR_HALF: u64 = 8 * 1024;

const K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x2441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x4881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];
fn compress(state: &mut [u32; 4], block: &[u8]) {
    let mut x = [0u32; 16];
    for (i, w) in block.as_chunks::<4>().0.iter().enumerate() {
        x[i] = u32::from_le_bytes(*w);
    }
    let [mut a, mut b, mut c, mut d] = *state;
    let rotations = [
        [7, 12, 17, 22],
        [5, 9, 14, 20],
        [4, 11, 16, 23],
        [6, 10, 15, 21],
    ];
    for i in 0..64 {
        let (f, g) = match i / 16 {
            0 => ((b & c) | (!b & d), i),
            1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
            2 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let n = b.wrapping_add(
            a.wrapping_add(f)
                .wrapping_add(K[i])
                .wrapping_add(x[g])
                .rotate_left(rotations[i / 16][i % 4]),
        );
        (a, b, c, d) = (d, n, b, c);
    }
    for (s, v) in state.iter_mut().zip([a, b, c, d]) {
        *s = s.wrapping_add(v);
    }
}
fn digest(bytes: &[u8]) -> [u8; 16] {
    let mut state = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
    let (blocks, tail) = bytes.as_chunks::<64>();
    for block in blocks {
        compress(&mut state, block);
    }
    let len = bytes.len() as u32;
    let mut end = [0u8; 64];
    if tail.len() >= 56 {
        end[..tail.len()].copy_from_slice(tail);
        end[tail.len()] = 0x80;
        compress(&mut state, &end);
        end = [0; 64];
    } else {
        end[4..4 + tail.len()].copy_from_slice(tail);
        end[4 + tail.len()] = 0x80;
    }
    end[..4].copy_from_slice(&(len << 3).to_le_bytes());
    end[60..].copy_from_slice(&((len << 1) | 1).to_le_bytes());
    compress(&mut state, &end);
    let mut out = [0u8; 16];
    for (dst, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(state) {
        *dst = word.to_le_bytes();
    }
    out
}
fn container(root: &RootSignature) -> Result<Vec<u8>, crate::root_signature_codec::RootError> {
    let payload = root.encode_rts0()?;
    let size = 44 + payload.len();
    let mut data = Vec::with_capacity(size);
    data.extend_from_slice(b"DXBC");
    data.extend_from_slice(&[0; 16]);
    for v in [1u32, size as u32, 1, 36] {
        data.extend_from_slice(&v.to_le_bytes());
    }
    data.extend_from_slice(b"RTS0");
    data.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    data.extend_from_slice(&payload);
    let hash = digest(&data[20..]);
    data[4..20].copy_from_slice(&hash);
    Ok(data)
}
struct Blob {
    refs: u32,
    data: u64,
    len: u64,
}
struct Deserializer {
    refs: u32,
    original_version: u32,
    desc1: u64,
    desc2: u64,
    unconverted: u64,
    descriptor_allocation: u64,
}
#[derive(Default)]
struct State {
    blobs: BTreeMap<u64, Blob>,
    deserializers: BTreeMap<u64, Deserializer>,
}
fn write(m: &mut GuestMemory, p: u64, v: u64) -> Result<(), ExitReason> {
    m.write_u64(p, v).map_err(ExitReason::MemoryFault)
}
fn write32(m: &mut GuestMemory, p: u64, v: u32) -> Result<(), ExitReason> {
    m.write_u32(p, v).map_err(ExitReason::MemoryFault)
}
fn allocate_object(m: &mut GuestMemory, entries: &[u64]) -> Result<Option<u64>, ExitReason> {
    let obj = match m.map_heap_allocation(PROCESS_HEAP, 8 + entries.len() * 8) {
        Ok(p) => p,
        Err(_) => return Ok(None),
    };
    let init = (|| {
        write(m, obj, obj + 8)?;
        for (i, e) in entries.iter().enumerate() {
            write(m, obj + 8 + i as u64 * 8, *e)?;
        }
        Ok(())
    })();
    if let Err(error) = init {
        m.release_heap_allocation(PROCESS_HEAP, obj);
        return Err(error);
    }
    Ok(Some(obj))
}
fn allocate(
    m: &mut GuestMemory,
    s: &mut State,
    entries: [u64; 5],
    bytes: &[u8],
) -> Result<Option<u64>, ExitReason> {
    if s.blobs.len() >= 128 || bytes.len() > 65536 + 44 {
        return Ok(None);
    }
    let Some(obj) = allocate_object(m, &entries)? else {
        return Ok(None);
    };
    let data = match m.map_heap_allocation(PROCESS_HEAP, bytes.len().max(1)) {
        Ok(p) => p,
        Err(_) => {
            m.release_heap_allocation(PROCESS_HEAP, obj);
            return Ok(None);
        }
    };
    if let Err(e) = m.write_bytes(data, bytes).map_err(ExitReason::MemoryFault) {
        m.release_heap_allocation(PROCESS_HEAP, data);
        m.release_heap_allocation(PROCESS_HEAP, obj);
        return Err(e);
    }
    s.blobs.insert(
        obj,
        Blob {
            refs: 1,
            data,
            len: bytes.len() as u64,
        },
    );
    Ok(Some(obj))
}
fn rts0_payload(bytes: &[u8]) -> Result<&[u8], crate::root_signature_codec::RootError> {
    use crate::root_signature_codec::RootError;
    if bytes.len() < 44 || &bytes[..4] != b"DXBC" {
        return Err(RootError::Bounds);
    }
    let word = |offset: usize| -> Result<u32, RootError> {
        let end = offset.checked_add(4).ok_or(RootError::Bounds)?;
        Ok(u32::from_le_bytes(
            bytes
                .get(offset..end)
                .ok_or(RootError::Bounds)?
                .try_into()
                .map_err(|_| RootError::Bounds)?,
        ))
    };
    if word(24)? as usize != bytes.len() {
        return Err(RootError::Bounds);
    }
    let count = word(28)? as usize;
    if count == 0 || count > 16 {
        return Err(RootError::Bounds);
    }
    for index in 0..count {
        let part = word(32 + index * 4)? as usize;
        if part.checked_add(8).ok_or(RootError::Bounds)? > bytes.len() {
            return Err(RootError::Bounds);
        }
        if &bytes[part..part + 4] == b"RTS0" {
            let len = word(part + 4)? as usize;
            let start = part + 8;
            let end = start.checked_add(len).ok_or(RootError::Bounds)?;
            return bytes.get(start..end).ok_or(RootError::Bounds);
        }
    }
    Err(RootError::Unsupported)
}

fn convertible(root: &RootSignature, version: u32) -> bool {
    if version == 2 {
        return true;
    }
    root.parameters
        .iter()
        .all(|parameter| match &parameter.binding {
            crate::root_signature_codec::Binding::Table(ranges) => {
                ranges.iter().all(|range| range.flags == 0)
            }
            crate::root_signature_codec::Binding::Descriptor { flags, .. } => *flags == 0,
            crate::root_signature_codec::Binding::Constants { .. } => true,
        })
}

fn write_versioned_descriptor(
    m: &mut GuestMemory,
    base: u64,
    root: &RootSignature,
    version: u32,
) -> Result<(), ExitReason> {
    use crate::root_signature_codec::Binding;
    let count = root.parameters.len() as u64;
    let params = base + 48;
    write32(m, base, version)?;
    write32(m, base + 8, count as u32)?;
    write(m, base + 16, if count == 0 { 0 } else { params })?;
    write32(m, base + 24, 0)?;
    write(m, base + 32, 0)?;
    write32(m, base + 40, root.flags)?;
    let mut cursor = params + count * 32;
    cursor = cursor.div_ceil(8) * 8;
    for (index, parameter) in root.parameters.iter().enumerate() {
        let at = params + index as u64 * 32;
        let kind = match &parameter.binding {
            Binding::Table(ranges) => {
                let stride = if version == 1 { 20 } else { 24 };
                let range_base = cursor;
                cursor += ranges.len() as u64 * stride;
                for (range_index, range) in ranges.iter().enumerate() {
                    let r = range_base + range_index as u64 * stride;
                    for (offset, value) in [
                        (0, range.kind),
                        (4, range.count),
                        (8, range.register),
                        (12, range.space),
                    ] {
                        write32(m, r + offset, value)?;
                    }
                    if version == 2 {
                        write32(m, r + 16, range.flags)?;
                        write32(m, r + 20, range.offset)?;
                    } else {
                        write32(m, r + 16, range.offset)?;
                    }
                }
                write32(m, at + 8, ranges.len() as u32)?;
                write(m, at + 16, range_base)?;
                0
            }
            Binding::Constants {
                register,
                space,
                count,
            } => {
                write32(m, at + 8, *register)?;
                write32(m, at + 12, *space)?;
                write32(m, at + 16, *count)?;
                1
            }
            Binding::Descriptor {
                kind,
                register,
                space,
                flags,
            } => {
                write32(m, at + 8, *register)?;
                write32(m, at + 12, *space)?;
                if version == 2 {
                    write32(m, at + 16, *flags)?;
                }
                *kind
            }
        };
        write32(m, at, kind)?;
        write32(m, at + 24, parameter.visibility)?;
    }
    if cursor > base + DESCRIPTOR_HALF {
        return Err(LIMIT);
    }
    Ok(())
}

pub(super) fn register(registry: &mut ImportRegistry) {
    let shared = Arc::new(Mutex::new(State::default()));
    let s = Arc::clone(&shared);
    registry.register_with_status(
        PRIV,
        "BlobQueryInterface",
        ServiceStatus::Partial,
        move |a, _, m| {
            if a.r8 == 0 {
                return Ok(POINTER);
            };
            write(m, a.r8, 0)?;
            if a.rdx == 0 {
                return Ok(POINTER);
            };
            let mut iid = [0; 16];
            m.read_bytes(a.rdx, &mut iid)
                .map_err(ExitReason::MemoryFault)?;
            let mut st = s.lock().expect("blob state");
            let b = st.blobs.get_mut(&a.rcx).ok_or(LIMIT)?;
            if iid != IUNKNOWN && iid != IBLOB {
                return Ok(NOINTERFACE);
            };
            let next = b.refs.checked_add(1).ok_or(LIMIT)?;
            write(m, a.r8, a.rcx)?;
            b.refs = next;
            Ok(0)
        },
    );
    let s = Arc::clone(&shared);
    registry.register_with_status(
        PRIV,
        "BlobAddRef",
        ServiceStatus::Partial,
        move |a, _, _| {
            let mut st = s.lock().expect("blob state");
            let b = st.blobs.get_mut(&a.rcx).ok_or(LIMIT)?;
            b.refs = b.refs.checked_add(1).ok_or(LIMIT)?;
            Ok(u64::from(b.refs))
        },
    );
    let s = Arc::clone(&shared);
    registry.register_with_status(
        PRIV,
        "BlobRelease",
        ServiceStatus::Partial,
        move |a, _, m| {
            let mut st = s.lock().expect("blob state");
            let b = st.blobs.get_mut(&a.rcx).ok_or(LIMIT)?;
            b.refs -= 1;
            let n = b.refs;
            if n == 0 {
                let b = st.blobs.remove(&a.rcx).ok_or(LIMIT)?;
                let data = m.release_heap_allocation(PROCESS_HEAP, b.data);
                let obj = m.release_heap_allocation(PROCESS_HEAP, a.rcx);
                if !data || !obj {
                    return Err(LIMIT);
                }
            }
            Ok(u64::from(n))
        },
    );
    for (name, size) in [("BlobGetBufferPointer", false), ("BlobGetBufferSize", true)] {
        let s = Arc::clone(&shared);
        registry.register_with_status(PRIV, name, ServiceStatus::Partial, move |a, _, _| {
            let st = s.lock().expect("blob state");
            let b = st.blobs.get(&a.rcx).ok_or(LIMIT)?;
            Ok(if size { b.len } else { b.data })
        });
    }
    let entries = [
        "BlobQueryInterface",
        "BlobAddRef",
        "BlobRelease",
        "BlobGetBufferPointer",
        "BlobGetBufferSize",
    ]
    .map(|n| {
        registry
            .dynamic_trampolines()
            .expose(registry.service_index(PRIV, n).expect("blob slot"))
    });
    let deserializer_entries = [
        "DeserializerQueryInterface",
        "DeserializerAddRef",
        "DeserializerRelease",
        "DeserializerGetRootSignatureDescAtVersion",
        "DeserializerGetUnconvertedRootSignatureDesc",
    ];
    for name in deserializer_entries {
        let shared_methods = Arc::clone(&shared);
        registry.register_with_status(
            PRIV,
            name,
            ServiceStatus::Partial,
            move |a, _, m| match name {
                "DeserializerQueryInterface" => {
                    if a.r8 == 0 {
                        return Ok(POINTER);
                    }
                    write(m, a.r8, 0)?;
                    if a.rdx == 0 {
                        return Ok(POINTER);
                    }
                    let mut iid = [0; 16];
                    m.read_bytes(a.rdx, &mut iid)
                        .map_err(ExitReason::MemoryFault)?;
                    if iid != IUNKNOWN && iid != VERSIONED_DESERIALIZER {
                        return Ok(NOINTERFACE);
                    }
                    let mut st = shared_methods.lock().expect("root deserializer state");
                    let object = st.deserializers.get_mut(&a.rcx).ok_or(LIMIT)?;
                    object.refs = object.refs.checked_add(1).ok_or(LIMIT)?;
                    write(m, a.r8, a.rcx)?;
                    Ok(0)
                }
                "DeserializerAddRef" => {
                    let mut st = shared_methods.lock().expect("root deserializer state");
                    let object = st.deserializers.get_mut(&a.rcx).ok_or(LIMIT)?;
                    object.refs = object.refs.checked_add(1).ok_or(LIMIT)?;
                    Ok(u64::from(object.refs))
                }
                "DeserializerRelease" => {
                    let mut st = shared_methods.lock().expect("root deserializer state");
                    let object = st.deserializers.get_mut(&a.rcx).ok_or(LIMIT)?;
                    object.refs = object.refs.saturating_sub(1);
                    let refs = object.refs;
                    if refs == 0 {
                        let object = st.deserializers.remove(&a.rcx).ok_or(LIMIT)?;
                        if !m.release_heap_allocation(PROCESS_HEAP, object.descriptor_allocation)
                            || !m.release_heap_allocation(PROCESS_HEAP, a.rcx)
                        {
                            return Err(LIMIT);
                        }
                    }
                    Ok(u64::from(refs))
                }
                "DeserializerGetRootSignatureDescAtVersion" => {
                    if a.r8 == 0 {
                        return Ok(POINTER);
                    }
                    write(m, a.r8, 0)?;
                    let st = shared_methods.lock().expect("root deserializer state");
                    let object = st.deserializers.get(&a.rcx).ok_or(LIMIT)?;
                    let desc = match a.rdx as u32 {
                        1 => object.desc1,
                        2 => object.desc2,
                        _ => 0,
                    };
                    if desc == 0 {
                        return Ok(INVALID);
                    }
                    write(m, a.r8, desc)?;
                    Ok(0)
                }
                "DeserializerGetUnconvertedRootSignatureDesc" => {
                    let st = shared_methods.lock().expect("root deserializer state");
                    let object = st.deserializers.get(&a.rcx).ok_or(LIMIT)?;
                    let expected = if object.original_version == 1 {
                        object.desc1
                    } else {
                        object.desc2
                    };
                    if object.unconverted != expected {
                        return Err(LIMIT);
                    }
                    Ok(object.unconverted)
                }
                _ => Err(LIMIT),
            },
        );
    }
    let deserializer_vtable = deserializer_entries.map(|n| {
        registry
            .dynamic_trampolines()
            .expose(registry.service_index(PRIV, n).expect("deserializer slot"))
    });
    let deserializer_state = Arc::clone(&shared);
    registry.register_with_status(
        DLL,
        "D3D12CreateVersionedRootSignatureDeserializer",
        ServiceStatus::Partial,
        move |a, _, m| {
            if a.r9 == 0 {
                return Ok(POINTER);
            }
            write(m, a.r9, 0)?;
            if a.rcx == 0 || a.rdx == 0 || a.rdx > 65536 + 44 || a.r8 == 0 {
                return Ok(INVALID);
            }
            let mut iid = [0; 16];
            m.read_bytes(a.r8, &mut iid)
                .map_err(ExitReason::MemoryFault)?;
            if iid != IUNKNOWN && iid != VERSIONED_DESERIALIZER {
                return Ok(NOINTERFACE);
            }
            let mut bytes = vec![0u8; a.rdx as usize];
            m.read_bytes(a.rcx, &mut bytes)
                .map_err(ExitReason::MemoryFault)?;
            let Ok(root) = rts0_payload(&bytes).and_then(RootSignature::decode_rts0) else {
                return Ok(INVALID);
            };
            let descriptors =
                match m.map_heap_allocation(PROCESS_HEAP, DESCRIPTOR_ALLOCATION as usize) {
                    Ok(address) => address,
                    Err(_) => return Ok(OOM),
                };
            let desc1 = descriptors;
            let desc2 = descriptors + DESCRIPTOR_HALF;
            if convertible(&root, 1) {
                write_versioned_descriptor(m, desc1, &root, 1)?;
            }
            if convertible(&root, 2) {
                write_versioned_descriptor(m, desc2, &root, 2)?;
            }
            let Some(object) = allocate_object(m, &deserializer_vtable)? else {
                m.release_heap_allocation(PROCESS_HEAP, descriptors);
                return Ok(OOM);
            };
            let unconverted = if root.version == 1 { desc1 } else { desc2 };
            deserializer_state
                .lock()
                .expect("root deserializer state")
                .deserializers
                .insert(
                    object,
                    Deserializer {
                        refs: 1,
                        original_version: root.version,
                        desc1: if convertible(&root, 1) { desc1 } else { 0 },
                        desc2: if convertible(&root, 2) { desc2 } else { 0 },
                        unconverted,
                        descriptor_allocation: descriptors,
                    },
                );
            write(m, a.r9, object)?;
            Ok(0)
        },
    );
    let serializer_state = Arc::clone(&shared);
    registry.register_with_status(
        DLL,
        "D3D12SerializeVersionedRootSignature",
        ServiceStatus::Partial,
        move |a, _, m| {
            if a.rdx == 0 {
                return Ok(POINTER);
            };
            if a.r8 == a.rdx {
                return Ok(INVALID);
            };
            m.validate_access(a.rdx, 8, "write")
                .map_err(ExitReason::MemoryFault)?;
            if a.r8 != 0 {
                m.validate_access(a.r8, 8, "write")
                    .map_err(ExitReason::MemoryFault)?;
            }
            write(m, a.rdx, 0)?;
            if a.r8 != 0 {
                write(m, a.r8, 0)?;
            }
            let result = RootSignature::from_guest(m, a.rcx).and_then(|r| container(&r));
            let mut st = serializer_state.lock().expect("blob state");
            match result {
                Ok(bytes) => match allocate(m, &mut st, entries, &bytes)? {
                    Some(p) => {
                        write(m, a.rdx, p)?;
                        Ok(0)
                    }
                    None => Ok(OOM),
                },
                Err(_) => {
                    if a.r8 != 0
                        && let Some(p) = allocate(
                            m,
                            &mut st,
                            entries,
                            b"Unsupported or invalid root signature descriptor\0",
                        )?
                    {
                        write(m, a.r8, p)?;
                    }
                    Ok(INVALID)
                }
            }
        },
    );
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wave20_digest_vectors() {
        assert_eq!(
            digest(&[0x5a; 0]),
            [
                20, 13, 96, 246, 183, 117, 226, 186, 78, 74, 190, 212, 1, 178, 233, 161
            ]
        );
        assert_eq!(
            digest(&[0x5a; 1]),
            [
                113, 103, 250, 223, 63, 93, 156, 173, 76, 119, 245, 185, 232, 186, 212, 239
            ]
        );
        assert_eq!(
            digest(&[0x5a; 55]),
            [
                18, 155, 81, 95, 192, 183, 44, 72, 252, 169, 90, 191, 239, 178, 211, 206
            ]
        );
        assert_eq!(
            digest(&[0x5a; 56]),
            [
                41, 131, 47, 26, 163, 242, 157, 43, 84, 104, 249, 154, 52, 82, 45, 62
            ]
        );
        assert_eq!(
            digest(&[0x5a; 63]),
            [
                35, 59, 204, 72, 76, 242, 96, 227, 41, 202, 231, 136, 248, 253, 184, 251
            ]
        );
        assert_eq!(
            digest(&[0x5a; 64]),
            [
                30, 250, 76, 112, 21, 209, 3, 13, 29, 138, 200, 4, 92, 55, 74, 79
            ]
        );
        assert_eq!(
            digest(&[0x5a; 120]),
            [
                159, 37, 209, 61, 36, 43, 7, 222, 118, 173, 60, 15, 236, 168, 145, 67
            ]
        );
        assert_eq!(
            digest(&[0x5a; 128]),
            [
                169, 80, 13, 173, 251, 225, 49, 103, 153, 224, 151, 137, 28, 194, 147, 143
            ]
        );
    }
    #[test]
    fn wave20_container_structure() {
        let root = RootSignature {
            version: 1,
            flags: 0,
            parameters: vec![],
        };
        let b = container(&root).unwrap();
        assert_eq!(&b[..4], b"DXBC");
        assert_eq!(b.len(), 68);
        assert_eq!(&b[4..20], &digest(&b[20..]));
        assert_eq!(&b[36..40], b"RTS0");
        assert_eq!(RootSignature::decode_rts0(&b[44..]), Ok(root));
    }

    #[test]
    fn versioned_deserializer_round_trips_directly_indexed_flags() {
        use crate::cpu::CpuState;
        use crate::imports::{ImportRegistry, Win64Args};
        use crate::root_signature_codec::{Binding, Parameter};
        let root = RootSignature {
            version: 2,
            flags: 0xc00,
            parameters: vec![Parameter {
                visibility: 0,
                binding: Binding::Constants {
                    register: 0,
                    space: 0,
                    count: 4,
                },
            }],
        };
        let bytes = container(&root).unwrap();
        let payload = rts0_payload(&bytes).unwrap();
        assert_eq!(RootSignature::decode_rts0(payload).unwrap(), root);

        let mut registry = ImportRegistry::new();
        register(&mut registry);
        let mut memory = GuestMemory::new();
        let input = memory
            .map_heap_allocation(PROCESS_HEAP, bytes.len())
            .unwrap();
        memory.write_bytes(input, &bytes).unwrap();
        let iid = memory.map_heap_allocation(PROCESS_HEAP, 16).unwrap();
        memory.write_bytes(iid, &VERSIONED_DESERIALIZER).unwrap();
        let out = memory.map_heap_allocation(PROCESS_HEAP, 8).unwrap();
        let args = Win64Args {
            rcx: input,
            rdx: bytes.len() as u64,
            r8: iid,
            r9: out,
            rsp: 0,
        };
        let create = &registry
            .binding(DLL, "D3D12CreateVersionedRootSignatureDeserializer")
            .expect("deserializer creation service")
            .handler;
        assert_eq!(
            create(&args, &mut CpuState::default(), &mut memory).unwrap(),
            0
        );
        let object = memory.read_u64(out).unwrap();
        assert_ne!(object, 0);

        let call = |name, rcx, rdx, r8, memory: &mut GuestMemory| {
            let args = Win64Args {
                rcx,
                rdx,
                r8,
                r9: 0,
                rsp: 0,
            };
            (registry.binding(PRIV, name).expect(name).handler)(
                &args,
                &mut CpuState::default(),
                memory,
            )
            .unwrap()
        };
        let unconverted = call(
            "DeserializerGetUnconvertedRootSignatureDesc",
            object,
            0,
            0,
            &mut memory,
        );
        assert_ne!(unconverted, 0);
        assert_eq!(memory.read_u32(unconverted).unwrap(), 2);
        assert_eq!(memory.read_u32(unconverted + 8).unwrap(), 1);
        assert_eq!(memory.read_u32(unconverted + 40).unwrap(), 0xc00);

        let converted_out = memory.map_heap_allocation(PROCESS_HEAP, 8).unwrap();
        assert_eq!(
            call(
                "DeserializerGetRootSignatureDescAtVersion",
                object,
                1,
                converted_out,
                &mut memory,
            ),
            0
        );
        let converted = memory.read_u64(converted_out).unwrap();
        assert_eq!(memory.read_u32(converted).unwrap(), 1);
        assert_eq!(memory.read_u32(converted + 40).unwrap(), 0xc00);
        let parameter_count = memory.read_u32(converted + 8).unwrap();
        assert_eq!(parameter_count, 1);
        let params = memory.read_u64(converted + 16).unwrap();
        assert_eq!(memory.read_u32(params).unwrap(), 1);
        assert_eq!(memory.read_u32(params + 8).unwrap(), 0);
        assert_eq!(memory.read_u32(params + 16).unwrap(), 4);

        assert_eq!(call("DeserializerAddRef", object, 0, 0, &mut memory), 2);
        assert_eq!(call("DeserializerRelease", object, 0, 0, &mut memory), 1);
        assert_eq!(call("DeserializerRelease", object, 0, 0, &mut memory), 0);

        let unsupported_out = memory.map_heap_allocation(PROCESS_HEAP, 8).unwrap();
        // Recreate an object for version-conversion negative coverage.
        assert_eq!(
            create(&args, &mut CpuState::default(), &mut memory).unwrap(),
            0
        );
        let object = memory.read_u64(out).unwrap();
        assert_eq!(
            call(
                "DeserializerGetRootSignatureDescAtVersion",
                object,
                3,
                unsupported_out,
                &mut memory,
            ),
            INVALID
        );
        assert_eq!(memory.read_u64(unsupported_out).unwrap(), 0);
        assert_eq!(call("DeserializerRelease", object, 0, 0, &mut memory), 0);
    }

    #[test]
    fn versioned_deserializer_rejects_malformed_input_and_legacy_interface() {
        use crate::cpu::CpuState;
        use crate::imports::{ImportRegistry, Win64Args};
        use crate::root_signature_codec::Parameter;
        let root = RootSignature {
            version: 1,
            flags: 0,
            parameters: Vec::<Parameter>::new(),
        };
        let bytes = container(&root).unwrap();
        let mut registry = ImportRegistry::new();
        register(&mut registry);
        let mut memory = GuestMemory::new();
        let input = memory
            .map_heap_allocation(PROCESS_HEAP, bytes.len())
            .unwrap();
        memory.write_bytes(input, &bytes).unwrap();
        let iid = memory.map_heap_allocation(PROCESS_HEAP, 16).unwrap();
        memory.write_bytes(iid, &VERSIONED_DESERIALIZER).unwrap();
        let out = memory.map_heap_allocation(PROCESS_HEAP, 8).unwrap();
        let create = &registry
            .binding(DLL, "D3D12CreateVersionedRootSignatureDeserializer")
            .expect("deserializer creation service")
            .handler;
        for length in [0, 3, 43, bytes.len() - 1, bytes.len() + 1] {
            let args = Win64Args {
                rcx: input,
                rdx: length as u64,
                r8: iid,
                r9: out,
                rsp: 0,
            };
            memory.write_u64(out, 1).unwrap();
            assert_eq!(
                create(&args, &mut CpuState::default(), &mut memory).unwrap(),
                INVALID,
                "length {length}"
            );
            assert_eq!(memory.read_u64(out).unwrap(), 0);
        }

        // IID_ID3D12RootSignatureDeserializer is the legacy unversioned COM
        // interface. This bounded implementation deliberately exposes only the
        // versioned interface, so creation with the legacy IID is E_NOINTERFACE.
        let legacy = [
            0x7b, 0x64, 0xab, 0x34, 0xc8, 0x3c, 0xac, 0x46, 0x84, 0x1b, 0xc0, 0x96, 0x56, 0x45,
            0xc0, 0x46,
        ];
        memory.write_bytes(iid, &legacy).unwrap();
        let args = Win64Args {
            rcx: input,
            rdx: bytes.len() as u64,
            r8: iid,
            r9: out,
            rsp: 0,
        };
        memory.write_u64(out, 1).unwrap();
        assert_eq!(
            create(&args, &mut CpuState::default(), &mut memory).unwrap(),
            NOINTERFACE
        );
        assert_eq!(memory.read_u64(out).unwrap(), 0);
    }
}
