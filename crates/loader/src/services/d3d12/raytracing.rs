// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded parsing helpers for the public x64 DXR acceleration-structure ABI.
//!
//! The CPU-reference service stores decoded geometry itself. These helpers only
//! decode public guest-memory structures and byte arrays; they do not model a
//! vendor hardware acceleration-structure format.

use crate::memory::GuestMemory;

use super::{E_INVALIDARG, E_POINTER};

pub(super) const INSTANCE_DESC_BYTES: u64 = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Inputs {
    pub ty: u32,
    pub flags: u32,
    pub count: u32,
    pub layout: u32,
    pub descs: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Geometry {
    pub ty: u32,
    pub flags: u32,
    pub transform3x4: u64,
    pub index_format: u32,
    pub vertex_format: u32,
    pub index_count: u32,
    pub vertex_count: u32,
    pub index_buffer: u64,
    pub vertex_buffer: u64,
    pub vertex_stride: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Instance {
    pub transform: [[f32; 4]; 3],
    pub id: u32,
    pub mask: u32,
    pub flags: u32,
    pub blas: u64,
}

pub(super) fn align256(value: u64) -> u64 {
    value.div_ceil(256) * 256
}

pub(super) fn prebuild_sizes(elements: u64, allow_update: bool) -> (u64, u64, u64) {
    let result = align256(128 + elements.saturating_mul(64));
    let scratch = align256(256 + elements.saturating_mul(64));
    let update = if allow_update { scratch } else { 0 };
    (result, scratch, update)
}

pub(super) fn compacted_size(elements: u64) -> u64 {
    align256(128 + elements.saturating_mul(32))
}

pub(super) fn read_inputs(memory: &GuestMemory, address: u64) -> Result<Inputs, u64> {
    if address == 0 {
        return Err(E_POINTER);
    }
    let read32 = |offset| memory.read_u32(address + offset).map_err(|_| E_POINTER);
    let inputs = Inputs {
        ty: read32(0)?,
        flags: read32(4)?,
        count: read32(8)?,
        layout: read32(12)?,
        descs: memory.read_u64(address + 16).map_err(|_| E_POINTER)?,
    };
    if inputs.ty > 1
        || inputs.flags & !0x3f != 0
        || inputs.count == 0
        || inputs.count > 4096
        || inputs.layout > 1
        || inputs.descs == 0
    {
        return Err(E_INVALIDARG);
    }
    Ok(inputs)
}

pub(super) fn read_geometry(memory: &GuestMemory, address: u64) -> Result<Geometry, u64> {
    if address == 0 {
        return Err(E_POINTER);
    }
    let read32 = |offset| memory.read_u32(address + offset).map_err(|_| E_POINTER);
    let read64 = |offset| memory.read_u64(address + offset).map_err(|_| E_POINTER);
    let geometry = Geometry {
        ty: read32(0)?,
        flags: read32(4)?,
        transform3x4: read64(8)?,
        index_format: read32(16)?,
        vertex_format: read32(20)?,
        index_count: read32(24)?,
        vertex_count: read32(28)?,
        index_buffer: read64(32)?,
        vertex_buffer: read64(40)?,
        vertex_stride: read64(48)?,
    };
    if geometry.flags & !3 != 0 {
        return Err(E_INVALIDARG);
    }
    Ok(geometry)
}

pub(super) fn geometry_address(
    memory: &GuestMemory,
    inputs: Inputs,
    index: u32,
) -> Result<u64, u64> {
    if inputs.layout == 0 {
        inputs
            .descs
            .checked_add(u64::from(index) * 56)
            .ok_or(E_INVALIDARG)
    } else {
        memory
            .read_u64(inputs.descs + u64::from(index) * 8)
            .map_err(|_| E_POINTER)
    }
}

pub(super) fn decode_instance(bytes: &[u8]) -> Result<Instance, u64> {
    if bytes.len() < INSTANCE_DESC_BYTES as usize {
        return Err(E_INVALIDARG);
    }
    let f32_at = |index: usize| {
        f32::from_le_bytes(
            bytes[index * 4..index * 4 + 4]
                .try_into()
                .expect("four float bytes"),
        )
    };
    let mut transform = [[0.0; 4]; 3];
    for (row, values) in transform.iter_mut().enumerate() {
        for (column, value) in values.iter_mut().enumerate() {
            *value = f32_at(row * 4 + column);
        }
    }
    let id_mask = u32::from_le_bytes(bytes[48..52].try_into().expect("id/mask"));
    let contribution_flags = u32::from_le_bytes(bytes[52..56].try_into().expect("flags"));
    let instance = Instance {
        transform,
        id: id_mask & 0x00ff_ffff,
        mask: id_mask >> 24,
        flags: contribution_flags >> 24,
        blas: u64::from_le_bytes(bytes[56..64].try_into().expect("blas address")),
    };
    if instance.blas == 0 || instance.mask == 0 {
        return Err(E_INVALIDARG);
    }
    Ok(instance)
}

pub(super) fn f32_triplet(bytes: &[u8], offset: usize) -> Result<[f32; 3], u64> {
    let end = offset.checked_add(12).ok_or(E_INVALIDARG)?;
    let bytes = bytes.get(offset..end).ok_or(E_INVALIDARG)?;
    Ok([
        f32::from_le_bytes(bytes[0..4].try_into().expect("x")),
        f32::from_le_bytes(bytes[4..8].try_into().expect("y")),
        f32::from_le_bytes(bytes[8..12].try_into().expect("z")),
    ])
}

pub(super) fn apply_transform(point: [f32; 3], transform: &[[f32; 4]; 3]) -> [f32; 3] {
    std::array::from_fn(|row| {
        transform[row][0] * point[0]
            + transform[row][1] * point[1]
            + transform[row][2] * point[2]
            + transform[row][3]
    })
}

pub(super) fn decode_transform(bytes: &[u8]) -> Result<[[f32; 4]; 3], u64> {
    if bytes.len() < 48 {
        return Err(E_INVALIDARG);
    }
    let mut transform = [[0.0; 4]; 3];
    for (row, values) in transform.iter_mut().enumerate() {
        for (column, value) in values.iter_mut().enumerate() {
            let start = (row * 4 + column) * 4;
            *value = f32::from_le_bytes(bytes[start..start + 4].try_into().expect("matrix word"));
        }
    }
    Ok(transform)
}

pub(super) fn write_header(ty: u32, elements: u64, compacted: bool) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(b"XNRAS\0\0\x01");
    bytes[8..12].copy_from_slice(&ty.to_le_bytes());
    bytes[12..16].copy_from_slice(&(compacted as u32).to_le_bytes());
    bytes[16..24].copy_from_slice(&elements.to_le_bytes());
    bytes
}

pub(super) const SERIALIZED_HEADER_BYTES: usize = 64;
const DRIVER_GUID: &[u8; 16] = b"XENORA_RTAS_0001";
const DRIVER_VERSION: [u8; 16] = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const PAYLOAD_MAGIC: &[u8; 8] = b"XNRASER1";

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], u64> {
        let end = self.at.checked_add(count).ok_or(E_INVALIDARG)?;
        let bytes = self.bytes.get(self.at..end).ok_or(E_INVALIDARG)?;
        self.at = end;
        Ok(bytes)
    }
    fn u32(&mut self) -> Result<u32, u64> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().expect("u32 bytes"),
        ))
    }
    fn u64(&mut self) -> Result<u64, u64> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().expect("u64 bytes"),
        ))
    }
    fn f32(&mut self) -> Result<f32, u64> {
        Ok(f32::from_bits(self.u32()?))
    }
}

/// Encode the decoded CPU-reference acceleration structure in Xenora's
/// deterministic serialized form. The first 64 bytes intentionally mirror the
/// public serialized-header fields used by applications, but the following
/// payload is not a Windows or hardware acceleration-structure format.
pub(super) fn serialize(source: &super::AccelerationStructure) -> Result<(Vec<u8>, u64, u64), u64> {
    if !source.opaque {
        return Err(super::E_NOTIMPL);
    }
    let pointer_count = if source.ty == 0 {
        source.instances.len() as u64
    } else {
        0
    };
    let mut body = Vec::new();
    push_u32(&mut body, source.ty);
    push_u32(
        &mut body,
        u32::from(source.compacted)
            | u32::from(source.allow_update) << 1
            | u32::from(source.opaque) << 2,
    );
    push_u64(&mut body, source.elements);
    push_u32(&mut body, source.input_count);
    push_u32(&mut body, 0);
    push_u64(&mut body, source.triangles.len() as u64);
    for triangle in &source.triangles {
        for point in triangle {
            for value in point {
                push_u32(&mut body, value.to_bits());
            }
        }
    }
    push_u64(&mut body, source.instances.len() as u64);
    for instance in &source.instances {
        for row in instance.transform {
            for value in row {
                push_u32(&mut body, value.to_bits());
            }
        }
        push_u32(&mut body, instance.id);
        push_u32(&mut body, instance.mask);
        push_u32(&mut body, instance.flags);
        push_u32(&mut body, 0);
    }
    push_u64(&mut body, source.geometries.len() as u64);
    for geometry in &source.geometries {
        push_u64(&mut body, u64::from(geometry.flags));
        push_u64(&mut body, u64::from(geometry.transform_present));
        push_u64(&mut body, u64::from(geometry.index_format));
        push_u64(&mut body, u64::from(geometry.vertex_format));
        push_u64(&mut body, u64::from(geometry.index_count));
        push_u64(&mut body, u64::from(geometry.vertex_count));
        push_u64(&mut body, geometry.vertex_stride);
        push_u64(&mut body, geometry.indices.len() as u64);
        for index in &geometry.indices {
            push_u32(&mut body, *index);
        }
    }

    let mut payload = Vec::with_capacity(body.len() + 16);
    payload.extend_from_slice(PAYLOAD_MAGIC);
    payload.extend_from_slice(&(body.len() as u64).to_le_bytes());
    payload.extend_from_slice(&body);
    let serialized_size = align256(
        (SERIALIZED_HEADER_BYTES as u64)
            .saturating_add(pointer_count.saturating_mul(8))
            .saturating_add(payload.len() as u64),
    );
    if serialized_size > 16 * 1024 * 1024 {
        return Err(E_INVALIDARG);
    }
    let deserialized_size = prebuild_sizes(source.elements, source.allow_update).0;
    let mut bytes = vec![0u8; serialized_size as usize];
    bytes[..16].copy_from_slice(DRIVER_GUID);
    bytes[16..32].copy_from_slice(&DRIVER_VERSION);
    bytes[32..40].copy_from_slice(&serialized_size.to_le_bytes());
    bytes[40..48].copy_from_slice(&deserialized_size.to_le_bytes());
    bytes[48..56].copy_from_slice(&pointer_count.to_le_bytes());
    let mut at = SERIALIZED_HEADER_BYTES;
    for instance in &source.instances {
        bytes[at..at + 8].copy_from_slice(&instance.blas.to_le_bytes());
        at += 8;
    }
    bytes[at..at + payload.len()].copy_from_slice(&payload);
    Ok((bytes, deserialized_size, pointer_count))
}

/// Return the public driver-matching status for Xenora's deterministic
/// serialized-acceleration-structure identifier.
pub(super) fn driver_matching_identifier(bytes: &[u8]) -> u64 {
    if bytes.len() < 32 || bytes[..16] != DRIVER_GUID[..] {
        2 // UNRECOGNIZED
    } else if bytes[16..32] != DRIVER_VERSION[..] {
        3 // INCOMPATIBLE_VERSION
    } else {
        0 // COMPATIBLE_WITH_DEVICE
    }
}

pub(super) fn serialized_header(bytes: &[u8]) -> Result<(u64, u64, u64), u64> {
    if bytes.len() < SERIALIZED_HEADER_BYTES
        || bytes[..16] != DRIVER_GUID[..]
        || bytes[16..32] != DRIVER_VERSION[..]
    {
        return Err(E_INVALIDARG);
    }
    let serialized = u64::from_le_bytes(bytes[32..40].try_into().expect("serialized size"));
    let deserialized = u64::from_le_bytes(bytes[40..48].try_into().expect("deserialized size"));
    let pointers = u64::from_le_bytes(bytes[48..56].try_into().expect("pointer count"));
    if serialized < SERIALIZED_HEADER_BYTES as u64
        || !serialized.is_multiple_of(256)
        || serialized > 16 * 1024 * 1024
        || !deserialized.is_multiple_of(256)
        || pointers > 4096
        || bytes[56..SERIALIZED_HEADER_BYTES]
            .iter()
            .any(|byte| *byte != 0)
    {
        return Err(E_INVALIDARG);
    }
    Ok((serialized, deserialized, pointers))
}

/// Decode Xenora's deterministic serialized CPU-reference representation.
pub(super) fn deserialize(bytes: &[u8]) -> Result<(super::AccelerationStructure, u64), u64> {
    let (serialized_size, deserialized_size, pointer_count) = serialized_header(bytes)?;
    if bytes.len() != serialized_size as usize {
        return Err(E_INVALIDARG);
    }
    let pointer_bytes = usize::try_from(pointer_count)
        .ok()
        .and_then(|count| count.checked_mul(8))
        .ok_or(E_INVALIDARG)?;
    let payload_start = SERIALIZED_HEADER_BYTES
        .checked_add(pointer_bytes)
        .ok_or(E_INVALIDARG)?;
    if payload_start >= bytes.len() {
        return Err(E_INVALIDARG);
    }
    let mut pointers = Vec::with_capacity(pointer_count as usize);
    for index in 0..pointer_count as usize {
        let start = SERIALIZED_HEADER_BYTES + index * 8;
        let pointer = u64::from_le_bytes(bytes[start..start + 8].try_into().expect("pointer"));
        if pointer == 0 {
            return Err(E_INVALIDARG);
        }
        pointers.push(pointer);
    }

    let mut cursor = Cursor {
        bytes: &bytes[payload_start..],
        at: 0,
    };
    if cursor.take(8)? != PAYLOAD_MAGIC {
        return Err(E_INVALIDARG);
    }
    let body_len = usize::try_from(cursor.u64()?).map_err(|_| E_INVALIDARG)?;
    let body_start = cursor.at;
    let ty = cursor.u32()?;
    let flags = cursor.u32()?;
    let elements = cursor.u64()?;
    let input_count = cursor.u32()?;
    if cursor.u32()? != 0 || ty > 1 || flags & !7 != 0 || flags & 4 == 0 {
        return Err(E_INVALIDARG);
    }
    let triangle_count = usize::try_from(cursor.u64()?).map_err(|_| E_INVALIDARG)?;
    if triangle_count > 4096 {
        return Err(E_INVALIDARG);
    }
    let mut triangles = Vec::with_capacity(triangle_count);
    for _ in 0..triangle_count {
        let mut triangle = [[0.0; 3]; 3];
        for point in &mut triangle {
            for value in point {
                *value = cursor.f32()?;
            }
        }
        triangles.push(triangle);
    }
    let instance_count = usize::try_from(cursor.u64()?).map_err(|_| E_INVALIDARG)?;
    if instance_count > 4096 || (ty == 0 && instance_count as u64 != pointer_count) {
        return Err(E_INVALIDARG);
    }
    let mut instances = Vec::with_capacity(instance_count);
    let mut read_instance = |blas: u64| -> Result<Instance, u64> {
        let mut transform = [[0.0; 4]; 3];
        for row in &mut transform {
            for value in row {
                *value = cursor.f32()?;
            }
        }
        let id = cursor.u32()?;
        let mask = cursor.u32()?;
        let instance_flags = cursor.u32()?;
        if cursor.u32()? != 0 || mask == 0 {
            return Err(E_INVALIDARG);
        }
        Ok(Instance {
            transform,
            id,
            mask,
            flags: instance_flags,
            blas,
        })
    };
    if ty == 0 {
        for blas in pointers.iter().take(instance_count) {
            instances.push(read_instance(*blas)?);
        }
    } else {
        for _ in 0..instance_count {
            instances.push(read_instance(0)?);
        }
    }
    let geometry_count = usize::try_from(cursor.u64()?).map_err(|_| E_INVALIDARG)?;
    if geometry_count > 4096 {
        return Err(E_INVALIDARG);
    }
    let mut geometries = Vec::with_capacity(geometry_count);
    for _ in 0..geometry_count {
        let flags = u32::try_from(cursor.u64()?).map_err(|_| E_INVALIDARG)?;
        let transform_present = match cursor.u64()? {
            0 => false,
            1 => true,
            _ => return Err(E_INVALIDARG),
        };
        let index_format = u32::try_from(cursor.u64()?).map_err(|_| E_INVALIDARG)?;
        let vertex_format = u32::try_from(cursor.u64()?).map_err(|_| E_INVALIDARG)?;
        let index_count = u32::try_from(cursor.u64()?).map_err(|_| E_INVALIDARG)?;
        let vertex_count = u32::try_from(cursor.u64()?).map_err(|_| E_INVALIDARG)?;
        let vertex_stride = cursor.u64()?;
        let index_len = usize::try_from(cursor.u64()?).map_err(|_| E_INVALIDARG)?;
        if index_len > 4096 * 3 {
            return Err(E_INVALIDARG);
        }
        let mut indices = Vec::with_capacity(index_len);
        for _ in 0..index_len {
            indices.push(cursor.u32()?);
        }
        let expected_indices = if index_count == 0 {
            vertex_count as usize
        } else {
            index_count as usize
        };
        if flags & !3 != 0
            || vertex_format != 6
            || vertex_count == 0
            || vertex_stride < 12
            || indices.len() != expected_indices
            || indices.iter().any(|index| *index >= vertex_count)
            || (index_count == 0
                && (index_format != 0 || vertex_count % 3 != 0 || indices.len() % 3 != 0))
            || (index_count != 0
                && (!matches!(index_format, 42 | 57)
                    || index_count % 3 != 0
                    || indices.len() % 3 != 0))
        {
            return Err(E_INVALIDARG);
        }
        geometries.push(super::GeometryState {
            flags,
            transform_present,
            index_format,
            vertex_format,
            index_count,
            vertex_count,
            vertex_stride,
            indices,
        });
    }
    let body_end = body_start.checked_add(body_len).ok_or(E_INVALIDARG)?;
    if cursor.at != body_end
        || bytes[payload_start + cursor.at..]
            .iter()
            .any(|byte| *byte != 0)
    {
        return Err(E_INVALIDARG);
    }
    let expected_elements = if ty == 0 {
        instances.len() as u64
    } else {
        triangles.len() as u64
    };
    if elements != expected_elements
        || (ty == 0 && input_count as usize != instances.len())
        || (ty == 1 && input_count as usize != geometries.len())
        || deserialized_size != prebuild_sizes(elements, flags & 2 != 0).0
    {
        return Err(E_INVALIDARG);
    }
    Ok((
        super::AccelerationStructure {
            ty,
            elements,
            triangles,
            instances,
            compacted: flags & 1 != 0,
            allow_update: flags & 2 != 0,
            input_count,
            opaque: true,
            geometries,
        },
        deserialized_size,
    ))
}
