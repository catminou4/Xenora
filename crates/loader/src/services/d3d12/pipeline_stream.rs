// SPDX-License-Identifier: GPL-3.0-or-later
//! Strict bounded parsing of the public D3D12 pipeline-state stream format.
//!
//! Subobjects are eight-byte aligned and use the public helper-layout rules:
//! a four-byte type tag, four bytes of alignment padding, then the payload.
//! This module only decodes and bounds-checks the stream. Semantic pipeline
//! validation remains in the parent COM service.

use crate::memory::GuestMemory;

use super::{E_INVALIDARG, E_NOTIMPL, E_POINTER};

pub(super) const TYPE_ROOT_SIGNATURE: u32 = 0;
pub(super) const TYPE_VS: u32 = 1;
pub(super) const TYPE_PS: u32 = 2;
pub(super) const TYPE_CS: u32 = 6;
pub(super) const TYPE_BLEND: u32 = 8;
pub(super) const TYPE_RASTERIZER: u32 = 10;
pub(super) const TYPE_DEPTH_STENCIL: u32 = 11;
pub(super) const TYPE_INPUT_LAYOUT: u32 = 12;
pub(super) const TYPE_IB_STRIP_CUT_VALUE: u32 = 13;
pub(super) const TYPE_PRIMITIVE_TOPOLOGY: u32 = 14;
pub(super) const TYPE_RENDER_TARGET_FORMATS: u32 = 15;
pub(super) const TYPE_DEPTH_STENCIL_FORMAT: u32 = 16;
pub(super) const TYPE_AS: u32 = 24;
pub(super) const TYPE_MS: u32 = 25;

const MAX_STREAM_BYTES: u64 = 4096;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct ShaderBytecode {
    pub pointer: u64,
    pub length: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct RasterizerState {
    pub cull_mode: u32,
    pub front_counter_clockwise: bool,
    pub conservative: u32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct DepthStencilState {
    pub depth_enable: bool,
    pub stencil_enable: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct PipelineStream {
    pub root_signature: Option<u64>,
    pub vs: Option<ShaderBytecode>,
    pub ps: Option<ShaderBytecode>,
    pub cs: Option<ShaderBytecode>,
    pub amplification: Option<ShaderBytecode>,
    pub mesh: Option<ShaderBytecode>,
    pub blend_write_mask: Option<u8>,
    pub rasterizer: Option<RasterizerState>,
    pub depth_stencil: Option<DepthStencilState>,
    pub input_layout_elements: Option<u32>,
    pub strip_cut_value: Option<u32>,
    pub primitive_topology: Option<u32>,
    pub render_target_formats: Option<(u32, [u32; 8])>,
    pub depth_stencil_format: Option<u32>,
}

fn shader(memory: &GuestMemory, base: u64) -> Result<ShaderBytecode, u64> {
    let shader = ShaderBytecode {
        pointer: memory.read_u64(base + 8).map_err(|_| E_POINTER)?,
        length: memory.read_u64(base + 16).map_err(|_| E_POINTER)?,
    };
    if shader.pointer == 0 || shader.length == 0 || shader.length > 1024 * 1024 {
        return Err(E_INVALIDARG);
    }
    Ok(shader)
}

fn entry(offset: &mut u64, size: u64, stride: u64) -> Result<(), u64> {
    let end = offset.checked_add(stride).ok_or(E_INVALIDARG)?;
    if end > size {
        return Err(E_INVALIDARG);
    }
    *offset = end;
    Ok(())
}

/// Parse one stream. Unknown subobjects are not skipped by size guessing;
/// they fail explicitly, keeping the bounded decoder deterministic.
pub(super) fn parse_pipeline_stream(
    memory: &GuestMemory,
    desc: u64,
) -> Result<PipelineStream, u64> {
    if desc == 0 {
        return Err(E_POINTER);
    }
    let size = memory.read_u64(desc).map_err(|_| E_POINTER)?;
    let stream = memory.read_u64(desc + 8).map_err(|_| E_POINTER)?;
    if stream == 0 || !stream.is_multiple_of(8) || size == 0 || size > MAX_STREAM_BYTES {
        return Err(E_INVALIDARG);
    }
    let mut parsed = PipelineStream::default();
    let mut seen = Vec::new();
    let mut offset = 0u64;
    while offset < size {
        let base = stream.checked_add(offset).ok_or(E_INVALIDARG)?;
        let kind = memory.read_u32(base).map_err(|_| E_POINTER)?;
        if seen.contains(&kind) {
            return Err(E_INVALIDARG);
        }
        seen.push(kind);
        match kind {
            TYPE_ROOT_SIGNATURE => {
                entry(&mut offset, size, 16)?;
                let root = memory.read_u64(base + 8).map_err(|_| E_POINTER)?;
                if root == 0 {
                    return Err(E_INVALIDARG);
                }
                parsed.root_signature = Some(root);
            }
            TYPE_VS | TYPE_PS | TYPE_CS | TYPE_AS | TYPE_MS => {
                entry(&mut offset, size, 24)?;
                let bytecode = shader(memory, base)?;
                match kind {
                    TYPE_VS => parsed.vs = Some(bytecode),
                    TYPE_PS => parsed.ps = Some(bytecode),
                    TYPE_CS => parsed.cs = Some(bytecode),
                    TYPE_AS => parsed.amplification = Some(bytecode),
                    TYPE_MS => parsed.mesh = Some(bytecode),
                    _ => unreachable!(),
                }
            }
            TYPE_BLEND => {
                entry(&mut offset, size, 336)?;
                // Payload starts at +8. The first render-target blend record
                // starts at payload+8; blend-enable/logic-op are its first two
                // dwords and the write mask is byte 36 of that record.
                let record = base + 8 + 8;
                if memory.read_u32(record).map_err(|_| E_POINTER)? != 0
                    || memory.read_u32(record + 4).map_err(|_| E_POINTER)? != 0
                {
                    return Err(E_NOTIMPL);
                }
                let mask = memory.read_u8(record + 36).map_err(|_| E_POINTER)?;
                if mask != 0x0f {
                    return Err(E_NOTIMPL);
                }
                parsed.blend_write_mask = Some(mask);
            }
            TYPE_RASTERIZER => {
                entry(&mut offset, size, 56)?;
                parsed.rasterizer = Some(RasterizerState {
                    cull_mode: memory.read_u32(base + 12).map_err(|_| E_POINTER)?,
                    front_counter_clockwise: memory.read_u32(base + 16).map_err(|_| E_POINTER)?
                        != 0,
                    conservative: memory.read_u32(base + 48).map_err(|_| E_POINTER)?,
                });
            }
            TYPE_DEPTH_STENCIL => {
                entry(&mut offset, size, 40)?;
                parsed.depth_stencil = Some(DepthStencilState {
                    depth_enable: memory.read_u32(base + 8).map_err(|_| E_POINTER)? != 0,
                    stencil_enable: memory.read_u32(base + 20).map_err(|_| E_POINTER)? != 0,
                });
            }
            TYPE_INPUT_LAYOUT => {
                entry(&mut offset, size, 24)?;
                let pointer = memory.read_u64(base + 8).map_err(|_| E_POINTER)?;
                let count = memory.read_u32(base + 16).map_err(|_| E_POINTER)?;
                if count > 32 || (count != 0 && pointer == 0) {
                    return Err(E_INVALIDARG);
                }
                parsed.input_layout_elements = Some(count);
            }
            TYPE_IB_STRIP_CUT_VALUE => {
                entry(&mut offset, size, 16)?;
                parsed.strip_cut_value = Some(memory.read_u32(base + 8).map_err(|_| E_POINTER)?);
            }
            TYPE_PRIMITIVE_TOPOLOGY => {
                entry(&mut offset, size, 16)?;
                parsed.primitive_topology = Some(memory.read_u32(base + 8).map_err(|_| E_POINTER)?);
            }
            TYPE_RENDER_TARGET_FORMATS => {
                entry(&mut offset, size, 48)?;
                let mut formats = [0u32; 8];
                for (index, format) in formats.iter_mut().enumerate() {
                    *format = memory
                        .read_u32(base + 8 + index as u64 * 4)
                        .map_err(|_| E_POINTER)?;
                }
                let count = memory.read_u32(base + 40).map_err(|_| E_POINTER)?;
                if count == 0 || count > 8 {
                    return Err(E_INVALIDARG);
                }
                parsed.render_target_formats = Some((count, formats));
            }
            TYPE_DEPTH_STENCIL_FORMAT => {
                entry(&mut offset, size, 16)?;
                parsed.depth_stencil_format =
                    Some(memory.read_u32(base + 8).map_err(|_| E_POINTER)?);
            }
            _ => return Err(E_NOTIMPL),
        }
    }
    if offset != size {
        return Err(E_INVALIDARG);
    }
    Ok(parsed)
}
