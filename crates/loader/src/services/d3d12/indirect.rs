// SPDX-License-Identifier: GPL-3.0-or-later
//! Strict bounded parsing of public D3D12 indirect command signatures.
//!
//! The x64 layout is derived from the public `d3d12.h` definitions: the
//! argument descriptor's anonymous union starts at byte four and the complete
//! descriptor is 16 bytes. Argument execution is implemented by the parent
//! service; this module deliberately contains no COM or execution state.

use crate::memory::GuestMemory;
use crate::root_signature_codec::{Binding, RootSignature};

use super::{E_INVALIDARG, E_NOTIMPL, E_POINTER};

pub(super) const MAX_INDIRECT_ARGUMENTS: usize = 16;
pub(super) const MAX_INDIRECT_BYTE_STRIDE: u32 = 4096;
pub(super) const MAX_INDIRECT_COMMANDS: u32 = 64;
pub(super) const ARGUMENT_DESC_BYTES: u64 = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum IndirectAction {
    Draw,
    DrawIndexed,
    Dispatch,
    DispatchMesh,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum IndirectArgumentKind {
    VertexBufferView { slot: u32 },
    IndexBufferView,
    Constant { root: u32, offset: u32, count: u32 },
    ConstantBufferView { root: u32 },
    ShaderResourceView { root: u32 },
    UnorderedAccessView { root: u32 },
    IncrementingConstant { root: u32, offset: u32 },
    Action(IndirectAction),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct IndirectArgument {
    pub kind: IndirectArgumentKind,
    pub offset: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct CommandSignature {
    pub byte_stride: u32,
    pub arguments: Vec<IndirectArgument>,
    pub action: IndirectAction,
}

fn payload_word(bytes: &[u8], offset: u32) -> Result<u32, u64> {
    let end = offset.checked_add(4).ok_or(E_INVALIDARG)? as usize;
    bytes
        .get(offset as usize..end)
        .map(|word| u32::from_le_bytes(word.try_into().expect("four bytes")))
        .ok_or(E_INVALIDARG)
}

impl CommandSignature {
    pub(super) fn word(
        &self,
        record: &[u8],
        argument: &IndirectArgument,
        index: u32,
    ) -> Result<u32, u64> {
        payload_word(record, argument.offset + index * 4)
    }

    pub(super) fn u64(&self, record: &[u8], argument: &IndirectArgument) -> Result<u64, u64> {
        let low = self.word(record, argument, 0)?;
        let high = self.word(record, argument, 1)?;
        Ok(u64::from(low) | u64::from(high) << 32)
    }
}

pub(super) fn parse_command_signature(
    memory: &GuestMemory,
    desc: u64,
    root_signature: Option<&RootSignature>,
) -> Result<CommandSignature, u64> {
    if desc == 0 {
        return Err(E_POINTER);
    }
    // D3D12_COMMAND_SIGNATURE_DESC x64: ByteStride @0, NumArgumentDescs @4,
    // pArgumentDescs @8, NodeMask @16. Only single-node zero is admitted.
    let byte_stride = memory.read_u32(desc).map_err(|_| E_POINTER)?;
    let count = memory.read_u32(desc + 4).map_err(|_| E_POINTER)? as usize;
    let descriptors = memory.read_u64(desc + 8).map_err(|_| E_POINTER)?;
    let node_mask = memory.read_u32(desc + 16).map_err(|_| E_POINTER)?;
    if count == 0 || count > MAX_INDIRECT_ARGUMENTS || descriptors == 0 {
        return Err(E_INVALIDARG);
    }
    if byte_stride == 0
        || byte_stride > MAX_INDIRECT_BYTE_STRIDE
        || !byte_stride.is_multiple_of(4)
        || node_mask != 0
    {
        return Err(E_INVALIDARG);
    }

    let mut used = 0u32;
    let mut arguments = Vec::with_capacity(count);
    let mut action = None;
    let mut vbv_slots = Vec::new();
    let mut index_buffer = false;
    let mut incrementing_constant = false;
    let mut constant_ranges: Vec<(u32, u32, u32)> = Vec::new();
    let mut last_root = None;
    let mut root_slots = Vec::new();
    let mut changes_root = false;
    for index in 0..count {
        let base = descriptors + index as u64 * ARGUMENT_DESC_BYTES;
        let argument_type = memory.read_u32(base).map_err(|_| E_POINTER)?;
        let root = memory.read_u32(base + 4).map_err(|_| E_POINTER)?;
        let second = memory.read_u32(base + 8).map_err(|_| E_POINTER)?;
        let third = memory.read_u32(base + 12).map_err(|_| E_POINTER)?;
        let offset = used;
        let (kind, bytes) = match argument_type {
            // Public enum order in d3d12.h.
            0 => (IndirectArgumentKind::Action(IndirectAction::Draw), 16),
            1 => (
                IndirectArgumentKind::Action(IndirectAction::DrawIndexed),
                20,
            ),
            2 => (IndirectArgumentKind::Action(IndirectAction::Dispatch), 12),
            3 => {
                if root >= 8 || vbv_slots.contains(&root) {
                    return Err(E_INVALIDARG);
                }
                vbv_slots.push(root);
                (IndirectArgumentKind::VertexBufferView { slot: root }, 16)
            }
            4 => {
                if index_buffer {
                    return Err(E_INVALIDARG);
                }
                index_buffer = true;
                (IndirectArgumentKind::IndexBufferView, 16)
            }
            5 => {
                if root >= 64 || second >= 64 || third == 0 || third > 64 {
                    return Err(E_INVALIDARG);
                }
                let end = second.checked_add(third).ok_or(E_INVALIDARG)?;
                if end > 64
                    || constant_ranges
                        .iter()
                        .any(|&(r, a, b)| r == root && second < b && a < end)
                {
                    return Err(E_INVALIDARG);
                }
                constant_ranges.push((root, second, end));
                (
                    IndirectArgumentKind::Constant {
                        root,
                        offset: second,
                        count: third,
                    },
                    third.checked_mul(4).ok_or(E_INVALIDARG)?,
                )
            }
            6 => (IndirectArgumentKind::ConstantBufferView { root }, 8),
            7 => (IndirectArgumentKind::ShaderResourceView { root }, 8),
            8 => (IndirectArgumentKind::UnorderedAccessView { root }, 8),
            // Dispatch rays needs DXR execution state and is deliberately not
            // admitted by this first indirect command-list slice.
            9 => return Err(E_NOTIMPL),
            10 => (
                IndirectArgumentKind::Action(IndirectAction::DispatchMesh),
                12,
            ),
            11 => {
                if incrementing_constant
                    || second >= 64
                    || constant_ranges
                        .iter()
                        .any(|&(r, a, b)| r == root && second < b && a < second + 1)
                {
                    return Err(E_INVALIDARG);
                }
                incrementing_constant = true;
                constant_ranges.push((root, second, second + 1));
                (
                    IndirectArgumentKind::IncrementingConstant {
                        root,
                        offset: second,
                    },
                    0,
                )
            }
            _ => return Err(E_INVALIDARG),
        };
        let root_binding = match kind {
            IndirectArgumentKind::Constant {
                root,
                offset: destination,
                count,
            } => Some((root, 1, destination, count)),
            IndirectArgumentKind::ConstantBufferView { root } => Some((root, 2, 0, 0)),
            IndirectArgumentKind::ShaderResourceView { root } => Some((root, 3, 0, 0)),
            IndirectArgumentKind::UnorderedAccessView { root } => Some((root, 4, 0, 0)),
            IndirectArgumentKind::IncrementingConstant { root, offset } => {
                Some((root, 1, offset, 1))
            }
            _ => None,
        };
        if let Some((root, expected, destination, count)) = root_binding {
            changes_root = true;
            if root >= 64 {
                return Err(E_INVALIDARG);
            }
            if last_root.is_some_and(|last| root < last) {
                return Err(E_INVALIDARG);
            }
            last_root = Some(root);
            if expected != 1 && root_slots.contains(&root) {
                return Err(E_INVALIDARG);
            }
            root_slots.push(root);
            let Some(signature) = root_signature else {
                return Err(E_INVALIDARG);
            };
            let Some(parameter) = signature.parameters.get(root as usize) else {
                return Err(E_INVALIDARG);
            };
            let compatible = match (&parameter.binding, expected) {
                (
                    Binding::Constants {
                        count: available, ..
                    },
                    1,
                ) => destination
                    .checked_add(count)
                    .is_some_and(|end| end <= *available),
                (Binding::Descriptor { kind, .. }, expected) => *kind == expected,
                _ => false,
            };
            if !compatible {
                return Err(E_INVALIDARG);
            }
        }
        if let IndirectArgumentKind::Action(current) = kind {
            if action.is_some() || index + 1 != count {
                return Err(E_INVALIDARG);
            }
            action = Some(current);
        }
        used = used.checked_add(bytes).ok_or(E_INVALIDARG)?;
        arguments.push(IndirectArgument { kind, offset });
    }
    let action = action.ok_or(E_INVALIDARG)?;
    if index_buffer && action != IndirectAction::DrawIndexed {
        return Err(E_INVALIDARG);
    }
    if matches!(
        action,
        IndirectAction::Dispatch | IndirectAction::DispatchMesh
    ) && (index_buffer || !vbv_slots.is_empty())
    {
        return Err(E_INVALIDARG);
    }
    if changes_root != root_signature.is_some() {
        return Err(E_INVALIDARG);
    }
    if used > byte_stride {
        return Err(E_INVALIDARG);
    }
    Ok(CommandSignature {
        byte_stride,
        arguments,
        action,
    })
}
