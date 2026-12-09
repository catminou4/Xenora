// SPDX-License-Identifier: GPL-3.0-or-later

//! Materialise the `CREATESTRUCTA` records and creation-data blobs for
//! guest-class dialog children.
//!
//! A template item's `extraCount` bytes are copied to the process heap. The
//! `CREATESTRUCTA` passed to `WM_NCCREATE` and `WM_CREATE` points at that
//! copy, carries the dialog handle as its parent, the dialog entry point's
//! `hInstance`, the item style and the mapped pixel rectangle. The class and
//! title strings follow the A or W entry point. Built-in controls never use
//! this path.

use super::windows::DialogChildSeed;
use crate::memory::{GuestMemory, PROCESS_HEAP};
use crate::services::{ERROR_NOACCESS, ERROR_NOT_ENOUGH_MEMORY};

pub(super) struct PreparedChild {
    pub hwnd: u64,
    pub entry: u64,
    pub scratch: u64,
    allocations: Vec<u64>,
}

impl PreparedChild {
    pub(super) fn release(&mut self, memory: &mut GuestMemory) {
        for address in self.allocations.drain(..) {
            let _ = memory.release_heap_allocation(PROCESS_HEAP, address);
        }
    }

    pub(super) fn take_allocations(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.allocations)
    }
}

fn allocate(
    memory: &mut GuestMemory,
    bytes: &[u8],
    allocations: &mut Vec<u64>,
) -> Result<u64, u32> {
    let address = memory
        .map_heap_allocation(PROCESS_HEAP, bytes.len())
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    allocations.push(address);
    memory
        .write_bytes(address, bytes)
        .map_err(|_| ERROR_NOACCESS)?;
    Ok(address)
}

fn text_bytes(text: &[u8], wide: bool) -> Vec<u8> {
    if wide {
        let mut bytes = Vec::with_capacity(text.len() * 2 + 2);
        for unit in text {
            bytes.extend_from_slice(&u16::from(*unit).to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
        bytes
    } else {
        let mut bytes = text.to_vec();
        bytes.push(0);
        bytes
    }
}

fn put_u64(bytes: &mut [u8; 80], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8; 80], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn prepare_one(
    memory: &mut GuestMemory,
    seed: &DialogChildSeed,
    parent: u64,
    instance: u64,
    wide: bool,
) -> Result<PreparedChild, u32> {
    let mut allocations = Vec::new();
    let result = (|| {
        let data = if seed.creation_data.is_empty() {
            None
        } else {
            Some(allocate(memory, &seed.creation_data, &mut allocations)?)
        };
        let class_bytes = text_bytes(&seed.class_name, wide);
        let class_name = allocate(memory, &class_bytes, &mut allocations)?;
        let title_bytes = text_bytes(&seed.text, wide);
        let title = allocate(memory, &title_bytes, &mut allocations)?;

        let mut create = [0u8; 80];
        put_u64(&mut create, 0, data.unwrap_or(0));
        put_u64(&mut create, 8, instance);
        put_u64(&mut create, 16, 0);
        put_u64(&mut create, 24, parent);
        put_u32(&mut create, 32, seed.rect.height as u32);
        put_u32(&mut create, 36, seed.rect.width as u32);
        put_u32(&mut create, 40, seed.rect.y as u32);
        put_u32(&mut create, 44, seed.rect.x as u32);
        put_u32(&mut create, 48, seed.style);
        put_u64(&mut create, 56, title);
        put_u64(&mut create, 64, class_name);
        put_u32(&mut create, 72, seed.ex_style);
        let scratch = allocate(memory, &create, &mut allocations)?;
        Ok(PreparedChild {
            hwnd: seed.hwnd,
            entry: seed.entry,
            scratch,
            allocations: std::mem::take(&mut allocations),
        })
    })();
    if result.is_err() {
        for address in allocations.drain(..) {
            let _ = memory.release_heap_allocation(PROCESS_HEAP, address);
        }
    }
    result
}

pub(super) fn prepare(
    memory: &mut GuestMemory,
    children: &[DialogChildSeed],
    parent: u64,
    instance: u64,
    wide: bool,
) -> Result<Vec<PreparedChild>, u32> {
    let mut prepared = Vec::with_capacity(children.len());
    for seed in children {
        match prepare_one(memory, seed, parent, instance, wide) {
            Ok(child) => prepared.push(child),
            Err(error) => {
                for child in &mut prepared {
                    child.release(memory);
                }
                return Err(error);
            }
        }
    }
    Ok(prepared)
}
