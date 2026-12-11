// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded read-only virtual files and caller-provided MMIO memory buffers.

use super::*;
use crate::services::files;
use xenora_dsound::riff::{self, Chunk, LIST, RIFF};

const MMIO_INFO_SIZE: usize = 112;
const CHUNK_INFO_SIZE: usize = 20;
const MMIOERR_CHUNKNOTFOUND: u32 = 265;
const INVALID: u32 = 11;
const INVALID_HANDLE: u32 = 5;
const FOURCC_MEM: u32 = u32::from_le_bytes(*b"MEM ");

struct Stream {
    bytes: Vec<u8>,
    position: usize,
    memory_base: u64,
    chunks: Vec<Chunk>,
    access: u32,
}

impl Stream {
    fn refresh_memory(&mut self, memory: &GuestMemory) -> bool {
        self.memory_base == 0 || memory.read_bytes(self.memory_base, &mut self.bytes).is_ok()
    }
}

#[derive(Default)]
pub(super) struct MmioState {
    streams: BTreeMap<u64, Stream>,
    next: u64,
}

fn open(
    context: &mut ServiceContext<'_>,
    name: u64,
    info: u64,
    flags: u32,
    wide: bool,
) -> Outcome<u64> {
    // VFS streams are read-only; caller-owned memory may be read/write.
    // No custom IO procedures or access to the host filesystem.
    if flags > 2 || (info != 0 && !context.memory.can_write(info, MMIO_INFO_SIZE)) {
        return Ok(0);
    }
    if info != 0 {
        context
            .memory
            .write_u32(info + 16, 259)
            .map_err(ExitReason::MemoryFault)?; // MMIOERR_CANNOTOPEN
        if context.memory.read_u64(info + 8).unwrap_or(1) != 0 {
            return Ok(0);
        }
    }
    let mut memory_base = 0;
    let bytes = if info != 0 && context.memory.read_u32(info + 4).ok() == Some(FOURCC_MEM) {
        let Some(length) = context
            .memory
            .read_u32(info + 32)
            .ok()
            .map(|n| n as usize)
            .filter(|n| *n <= riff::MAX_BYTES)
        else {
            return Ok(0);
        };
        memory_base = context.memory.read_u64(info + 40).unwrap_or(0);
        if memory_base == 0 || (flags != 0 && !context.memory.can_write(memory_base, length)) {
            return Ok(0);
        }
        let mut bytes = vec![0; length];
        if context.memory.read_bytes(memory_base, &mut bytes).is_err() {
            return Ok(0);
        }
        bytes
    } else {
        if flags != 0 {
            return Ok(0);
        }
        if info != 0
            && (context.memory.read_u64(info + 8).unwrap_or(1) != 0
                || context.memory.read_u32(info + 4).unwrap_or(1) != 0)
        {
            return Ok(0);
        }
        let name = if wide {
            files::read_guest_path(context.memory, name)
        } else {
            files::read_guest_path_a(context.memory, name)
        };
        let Ok(Some(path)) = name else {
            return Ok(0);
        };
        let Some(path) = files::resolve_bare_path(context.state, &path) else {
            return Ok(0);
        };
        let Some(bytes) = context
            .state
            .objects
            .lock()
            .expect("guest object state")
            .drive_file_bytes(path.trim_start_matches('\\'))
        else {
            return Ok(0);
        };
        if bytes.len() > riff::MAX_BYTES {
            return Ok(0);
        }
        bytes
    };
    let mut guard = context.state.winmm();
    let mmio = &mut guard.mmio;
    if mmio.streams.len() >= 16 {
        return Ok(0);
    }
    mmio.next = mmio.next.wrapping_add(1).max(1);
    let handle = 0x4d4d_0000_0000 | mmio.next;
    mmio.streams.insert(
        handle,
        Stream {
            bytes,
            position: 0,
            memory_base,
            chunks: Vec::new(),
            access: flags,
        },
    );
    if info != 0 {
        context
            .memory
            .write_u32(info + 16, 0)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(handle)
}

pub(crate) fn mmio_open_a(
    context: &mut ServiceContext<'_>,
    name: u64,
    info: u64,
    flags: u32,
) -> Outcome<u64> {
    open(context, name, info, flags, false)
}
pub(crate) fn mmio_open_w(
    context: &mut ServiceContext<'_>,
    name: u64,
    info: u64,
    flags: u32,
) -> Outcome<u64> {
    open(context, name, info, flags, true)
}
pub(crate) fn mmio_close(
    context: &mut ServiceContext<'_>,
    handle: u64,
    flags: u32,
) -> Outcome<u32> {
    if flags != 0 {
        return Ok(INVALID);
    }
    Ok(
        if context.state.winmm().mmio.streams.remove(&handle).is_some() {
            0
        } else {
            INVALID_HANDLE
        },
    )
}

fn chunk_info(chunk: Chunk) -> [u8; CHUNK_INFO_SIZE] {
    let mut bytes = [0; CHUNK_INFO_SIZE];
    for (index, value) in [chunk.id, chunk.size, chunk.kind, chunk.data as u32, 0]
        .into_iter()
        .enumerate()
    {
        bytes[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn matching_info(memory: &GuestMemory, ptr: u64, chunk: Chunk) -> bool {
    let mut bytes = [0; CHUNK_INFO_SIZE];
    memory.read_bytes(ptr, &mut bytes).is_ok() && bytes[..16] == chunk_info(chunk)[..16]
}

pub(crate) fn mmio_descend(
    context: &mut ServiceContext<'_>,
    handle: u64,
    child: u64,
    parent: u64,
    flags: u32,
) -> Outcome<u32> {
    let mut guard = context.state.winmm();
    let Some(stream) = guard.mmio.streams.get_mut(&handle) else {
        return Ok(INVALID_HANDLE);
    };
    if !context.memory.can_write(child, CHUNK_INFO_SIZE)
        || (flags != 0 && !context.memory.can_read(child, CHUNK_INFO_SIZE))
    {
        return Ok(INVALID);
    }
    let (id, kind) = match flags {
        0 => (None, None),
        0x10 => (context.memory.read_u32(child).ok(), None),
        0x20 => (Some(RIFF), context.memory.read_u32(child + 8).ok()),
        0x40 => (Some(LIST), context.memory.read_u32(child + 8).ok()),
        _ => return Ok(INVALID),
    };
    let (start, end, depth) = if parent == 0 {
        (stream.position, stream.bytes.len(), 0)
    } else {
        let Some(index) = stream
            .chunks
            .iter()
            .position(|chunk| matching_info(context.memory, parent, *chunk))
        else {
            return Ok(INVALID);
        };
        let container = stream.chunks[index];
        if !matches!(container.id, RIFF | LIST) {
            return Ok(INVALID);
        }
        (
            stream.position.max(container.content_start()),
            container.end,
            index + 1,
        )
    };
    if depth >= riff::MAX_DEPTH {
        return Ok(MMIOERR_CHUNKNOTFOUND);
    }
    if stream.access == 1 || !stream.refresh_memory(context.memory) {
        return Ok(MMIOERR_CHUNKNOTFOUND);
    }
    let Ok(chunk) = riff::find(&stream.bytes, start, end, id, kind) else {
        return Ok(MMIOERR_CHUNKNOTFOUND);
    };
    context
        .memory
        .write_bytes(child, &chunk_info(chunk))
        .map_err(ExitReason::MemoryFault)?;
    stream.chunks.truncate(depth);
    stream.chunks.push(chunk);
    stream.position = chunk.content_start();
    Ok(0)
}

pub(crate) fn mmio_ascend(
    context: &mut ServiceContext<'_>,
    handle: u64,
    info: u64,
    flags: u32,
) -> Outcome<u32> {
    let mut guard = context.state.winmm();
    let Some(stream) = guard.mmio.streams.get_mut(&handle) else {
        return Ok(INVALID_HANDLE);
    };
    if flags != 0 {
        return Ok(INVALID);
    }
    let Some(index) = stream
        .chunks
        .iter()
        .position(|chunk| matching_info(context.memory, info, *chunk))
    else {
        return Ok(INVALID);
    };
    stream.position = stream.chunks[index].padded_end;
    stream.chunks.truncate(index);
    Ok(0)
}

pub(crate) fn mmio_read(
    context: &mut ServiceContext<'_>,
    handle: u64,
    output: u64,
    count: i32,
) -> Outcome<i32> {
    let mut guard = context.state.winmm();
    let Some(stream) = guard.mmio.streams.get_mut(&handle) else {
        return Ok(-1);
    };
    let Ok(count) = usize::try_from(count) else {
        return Ok(-1);
    };
    if stream.access == 1 {
        return Ok(-1);
    }
    let count = count.min(stream.bytes.len().saturating_sub(stream.position));
    if count == 0 {
        return Ok(0);
    }
    if stream.memory_base != 0
        && context
            .memory
            .read_bytes(
                stream.memory_base + stream.position as u64,
                &mut stream.bytes[stream.position..stream.position + count],
            )
            .is_err()
    {
        return Ok(-1);
    }
    if context
        .memory
        .write_bytes(
            output,
            &stream.bytes[stream.position..stream.position + count],
        )
        .is_err()
    {
        return Ok(-1);
    }
    stream.position += count;
    Ok(count as i32)
}

pub(crate) fn mmio_seek(
    context: &mut ServiceContext<'_>,
    handle: u64,
    offset: i32,
    origin: i32,
) -> Outcome<i32> {
    let mut guard = context.state.winmm();
    let Some(stream) = guard.mmio.streams.get_mut(&handle) else {
        return Ok(-1);
    };
    let base = match origin {
        0 => 0,
        1 => stream.position as i64,
        2 => stream.bytes.len() as i64,
        _ => return Ok(-1),
    };
    let position = base + i64::from(offset);
    if position < 0 || position > stream.bytes.len() as i64 {
        return Ok(-1);
    }
    stream.position = position as usize;
    Ok(position as i32)
}

fn info_bytes(stream: &Stream, handle: u64) -> [u8; MMIO_INFO_SIZE] {
    let mut bytes = [0; MMIO_INFO_SIZE];
    if stream.memory_base != 0 {
        bytes[0..4].copy_from_slice(&stream.access.to_le_bytes());
        bytes[4..8].copy_from_slice(&FOURCC_MEM.to_le_bytes());
        bytes[32..36].copy_from_slice(&(stream.bytes.len() as u32).to_le_bytes());
        for (offset, value) in [
            (40, stream.memory_base),
            (48, stream.memory_base + stream.position as u64),
            (56, stream.memory_base + stream.bytes.len() as u64),
            (64, stream.memory_base + stream.bytes.len() as u64),
        ] {
            bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
    } else {
        bytes[76..80].copy_from_slice(&(stream.position as u32).to_le_bytes());
    }
    bytes[104..112].copy_from_slice(&handle.to_le_bytes());
    bytes
}

pub(crate) fn mmio_get_info(
    context: &mut ServiceContext<'_>,
    handle: u64,
    info: u64,
    flags: u32,
) -> Outcome<u32> {
    let guard = context.state.winmm();
    let Some(stream) = guard.mmio.streams.get(&handle) else {
        return Ok(INVALID_HANDLE);
    };
    if flags != 0 || !context.memory.can_write(info, MMIO_INFO_SIZE) {
        return Ok(INVALID);
    }
    context
        .memory
        .write_bytes(info, &info_bytes(stream, handle))
        .map_err(ExitReason::MemoryFault)?;
    Ok(0)
}

pub(crate) fn mmio_set_info(
    context: &mut ServiceContext<'_>,
    handle: u64,
    info: u64,
    flags: u32,
) -> Outcome<u32> {
    let mut guard = context.state.winmm();
    let Some(stream) = guard.mmio.streams.get_mut(&handle) else {
        return Ok(INVALID_HANDLE);
    };
    if flags != 0 || stream.memory_base == 0 {
        return Ok(INVALID);
    }
    let mut bytes = [0; MMIO_INFO_SIZE];
    if context.memory.read_bytes(info, &mut bytes).is_err() {
        return Ok(INVALID);
    }
    let expected = info_bytes(stream, handle);
    let supplied_flags = u32::from_le_bytes(bytes[..4].try_into().unwrap());
    let allowed_flags = stream.access | if stream.access != 0 { 0x1000_0000 } else { 0 };
    if supplied_flags & !allowed_flags != 0
        || supplied_flags & 3 != stream.access
        || bytes[4..48] != expected[4..48]
        || bytes[56..] != expected[56..]
    {
        return Ok(INVALID);
    }
    let next = u64::from_le_bytes(bytes[48..56].try_into().unwrap());
    let Some(offset) = next
        .checked_sub(stream.memory_base)
        .filter(|n| *n <= stream.bytes.len() as u64)
    else {
        return Ok(INVALID);
    };
    stream.position = offset as usize;
    Ok(0)
}

pub(crate) fn mmio_advance(
    context: &mut ServiceContext<'_>,
    handle: u64,
    info: u64,
    flags: u32,
) -> Outcome<u32> {
    // The caller-provided memory buffer contains the whole stream. Advancing
    // beyond its end is an error; there is no refill or host write path.
    if flags != 0
        && (flags != 1
            || !context
                .state
                .winmm()
                .mmio
                .streams
                .get(&handle)
                .is_some_and(|stream| stream.access != 0))
    {
        return Ok(INVALID);
    }
    mmio_set_info(context, handle, info, 0)
}

fn fourcc(context: &mut ServiceContext<'_>, text: u64, flags: u32, wide: bool) -> Outcome<u32> {
    if text == 0 || flags & !0x10 != 0 {
        return Ok(0);
    }
    let mut bytes = [b' '; 4];
    for (i, byte) in bytes.iter_mut().enumerate() {
        let unit = if wide {
            text.checked_add(2 * i as u64)
                .and_then(|p| context.memory.read_u16(p).ok())
        } else {
            text.checked_add(i as u64)
                .and_then(|p| context.memory.read_u8(p).ok())
                .map(u16::from)
        };
        let Some(unit) = unit else {
            return Ok(0);
        };
        if unit == 0 {
            break;
        }
        let Ok(unit) = u8::try_from(unit) else {
            return Ok(0);
        };
        *byte = if flags & 0x10 != 0 {
            unit.to_ascii_uppercase()
        } else {
            unit
        };
    }
    Ok(u32::from_le_bytes(bytes))
}
pub(crate) fn mmio_string_to_fourcc_a(
    context: &mut ServiceContext<'_>,
    text: u64,
    flags: u32,
) -> Outcome<u32> {
    fourcc(context, text, flags, false)
}
pub(crate) fn mmio_string_to_fourcc_w(
    context: &mut ServiceContext<'_>,
    text: u64,
    flags: u32,
) -> Outcome<u32> {
    fourcc(context, text, flags, true)
}
