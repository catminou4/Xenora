// SPDX-License-Identifier: GPL-3.0-or-later

//! Clocked synthetic waveform devices. Guest buffers are identified by their
//! WAVEHDR address and retain their ownership until a completion notification.

use super::*;
use crate::services::{events, user32};
use std::collections::{BTreeSet, VecDeque};
use xenora_dsound::{PcmEncoding, PcmFormat, decode_frame};

const INVALID_HANDLE: u32 = 5;
const BAD_DEVICE: u32 = 2;
const NOMEM: u32 = 7;
const NOT_SUPPORTED: u32 = 8;
const BAD_FORMAT: u32 = 32;
const STILL_PLAYING: u32 = 33;
const UNPREPARED: u32 = 34;
const INVALID: u32 = 11;
const DONE: u32 = 1;
const PREPARED: u32 = 2;
const INQUEUE: u32 = 16;
const HDR_SIZE: usize = 48;
const MAX_BUFFER: usize = 1024 * 1024;
const MAX_HEADERS: usize = 64;
const TICKS_PER_SECOND: u64 = 10_000_000;
const MAX_MIX_FRAMES: usize = 48_000;

#[derive(Clone, Copy)]
enum NotificationKind {
    None,
    Function,
    Event,
    Window,
    Thread,
}

#[derive(Clone, Copy)]
struct Notification {
    kind: NotificationKind,
    target: u64,
    instance: u64,
    handle: u64,
    message: u32,
    header: u64,
}

struct Queued {
    header: u64,
    data: u64,
    bytes: Vec<u8>,
    offset: usize,
}

struct Device {
    input: bool,
    format: PcmFormat,
    active: bool,
    position: u64,
    last: u64,
    fraction: u64,
    render_fraction: u64,
    render_cursor: u64,
    volume: u32,
    notification: Notification,
    prepared: BTreeSet<u64>,
    queue: VecDeque<Queued>,
}

impl Device {
    fn notify(&self, index: u32, header: u64) -> Notification {
        Notification {
            message: if self.input { 0x3be } else { 0x3bb } + index,
            header,
            ..self.notification
        }
    }
}

pub(super) struct WaveState {
    devices: BTreeMap<u64, Device>,
    next: u64,
    callbacks: VecDeque<Notification>,
    pending: BTreeMap<u64, [f32; 2]>,
    drained_until: u64,
    volume: u32,
}

impl Default for WaveState {
    fn default() -> Self {
        Self {
            devices: BTreeMap::new(),
            next: 0,
            callbacks: VecDeque::new(),
            pending: BTreeMap::new(),
            drained_until: 0,
            volume: u32::MAX,
        }
    }
}

fn signal(state: &ServicesState, wave: &mut WaveState, notification: Notification) -> bool {
    match notification.kind {
        NotificationKind::None => true,
        NotificationKind::Function => {
            wave.callbacks.push_back(notification);
            true
        }
        NotificationKind::Event => events::resolve_event_handle(state, notification.target)
            .is_ok_and(|event| event.signal(&state.hooks)),
        NotificationKind::Window | NotificationKind::Thread => user32::post_multimedia(
            state,
            notification.target,
            matches!(notification.kind, NotificationKind::Window),
            notification.message,
            notification.handle,
            notification.header,
        ),
    }
}

fn flags(memory: &GuestMemory, header: u64) -> Option<u32> {
    memory.read_u32(header.checked_add(24)?).ok()
}

fn complete(memory: &mut GuestMemory, device: &Device, buffer: &Queued) -> Outcome<Notification> {
    let flags = flags(memory, buffer.header).unwrap_or(PREPARED);
    if device.input {
        memory
            .write_u32(buffer.header + 12, buffer.offset as u32)
            .map_err(ExitReason::MemoryFault)?;
    }
    memory
        .write_u32(buffer.header + 24, (flags | DONE | PREPARED) & !INQUEUE)
        .map_err(ExitReason::MemoryFault)?;
    Ok(device.notify(2, buffer.header))
}

/// Absolute frame index on the 48 kHz synthetic output time line.
fn frame_at(ticks: u64) -> u64 {
    (u128::from(ticks) * 48_000 / u128::from(TICKS_PER_SECOND)) as u64
}

/// Move all queues by exact integer sample counts from the injected clock.
pub(super) fn pump_wave(state: &ServicesState, memory: &mut GuestMemory) -> Outcome<()> {
    advance_wave(state, memory, 0)
}

fn advance_wave(
    state: &ServicesState,
    memory: &mut GuestMemory,
    minimum_frame: u64,
) -> Outcome<()> {
    let now = state.clock.performance_count();
    let mut winmm = state.winmm();
    let wave = &mut winmm.wave;
    // Keep at most the latest second of the time line. Advancing a large
    // clock jump still moves all cursors and completes every queued header,
    // without allocating or decoding the skipped audio frames.
    let minimum_frame = minimum_frame
        .max(wave.drained_until)
        .max(frame_at(now).saturating_sub(MAX_MIX_FRAMES as u64));
    wave.pending = wave.pending.split_off(&minimum_frame);
    let mut notifications = Vec::new();
    for device in wave.devices.values_mut() {
        let elapsed = now.saturating_sub(device.last);
        device.last = now;
        if !device.active {
            continue;
        }
        if device.queue.is_empty() {
            device.fraction = 0;
            device.render_fraction = 0;
            device.render_cursor = frame_at(now);
            continue;
        }
        let scaled = u128::from(elapsed) * u128::from(device.format.sample_rate)
            + u128::from(device.fraction);
        let mut frames = (scaled / u128::from(TICKS_PER_SECOND)).min(u128::from(u64::MAX)) as u64;
        device.fraction = (scaled % u128::from(TICKS_PER_SECOND)) as u64;
        let align = device.format.block_align();
        while frames > 0 {
            let Some(buffer) = device.queue.front_mut() else {
                break;
            };
            let count = frames.min(((buffer.bytes.len() - buffer.offset) / align) as u64) as usize;
            let end = buffer.offset + count * align;
            if device.input {
                memory
                    .write_bytes(
                        buffer.data + buffer.offset as u64,
                        &buffer.bytes[buffer.offset..end],
                    )
                    .map_err(ExitReason::MemoryFault)?;
            } else {
                // Rational sample-and-hold conversion carries phase across
                // guest calls, buffer boundaries and short audio periods.
                let rate = u64::from(device.format.sample_rate);
                let old_phase = device.render_fraction;
                let output = old_phase + count as u64 * 48_000;
                let output_count = output / rate;
                device.render_fraction = output % rate;
                let cursor = device.render_cursor;
                let skip = minimum_frame.saturating_sub(cursor).min(output_count);
                // The absolute cursor includes silence between queue starts;
                // simultaneous streams contribute to the same frame index.
                for index in skip..output_count {
                    let source = (((index + 1) * rate - old_phase - 1) / 48_000) as usize;
                    let offset = buffer.offset + source * align;
                    let sample = decode_frame(device.format, &buffer.bytes[offset..offset + align])
                        .map_err(|_| ExitReason::ServiceAbiViolation)?;
                    let mixed = wave.pending.entry(cursor + index).or_default();
                    mixed[0] += sample[0] * (device.volume & 0xffff) as f32 / 65535.0;
                    mixed[1] += sample[1] * (device.volume >> 16) as f32 / 65535.0;
                }
                device.render_cursor += output_count;
            }
            buffer.offset = end;
            device.position = device.position.saturating_add(count as u64);
            frames -= count as u64;
            if end == buffer.bytes.len()
                && let Some(buffer) = device.queue.pop_front()
            {
                notifications.push(complete(memory, device, &buffer)?);
            }
        }
    }
    // A pause/resume at a fractional sample boundary can put one endpoint
    // frame past the clock quantization boundary; the same fixed bound still
    // applies to retained entries.
    while wave.pending.len() > MAX_MIX_FRAMES {
        wave.pending.pop_first();
    }
    for notification in notifications {
        signal(state, wave, notification);
    }
    Ok(())
}

impl ServicesState {
    pub(crate) fn has_started_wave(&self) -> bool {
        let wave = &self.winmm().wave;
        !wave.pending.is_empty()
            || wave
                .devices
                .values()
                .any(|device| device.active && !device.queue.is_empty())
    }

    pub(crate) fn drain_wave_pcm(
        &self,
        memory: &mut GuestMemory,
        frames: usize,
        period_end: u64,
    ) -> Outcome<Vec<f32>> {
        let end = frame_at(period_end);
        let start = end.saturating_sub(frames as u64);
        advance_wave(self, memory, start)?;
        let mut winmm = self.winmm();
        let wave = &mut winmm.wave;
        let mut result = vec![0.0; frames.saturating_mul(2)];
        let future = wave.pending.split_off(&end);
        for (frame, sample) in std::mem::replace(&mut wave.pending, future) {
            if frame >= start {
                let offset =
                    ((frame - start) as usize + frames.saturating_sub((end - start) as usize)) * 2;
                result[offset..offset + 2].copy_from_slice(&sample);
            }
        }
        wave.drained_until = wave.drained_until.max(end);
        Ok(result)
    }

    pub(crate) fn skip_wave_periods(
        &self,
        memory: &mut GuestMemory,
        missed: u64,
        first_end: u64,
    ) -> Outcome<()> {
        let final_end = first_end.saturating_add(missed.saturating_mul(100_000));
        let first_frame = frame_at(final_end).saturating_sub(480);
        advance_wave(self, memory, first_frame)
    }

    pub(crate) fn has_pending_wave_callback(&self) -> bool {
        !self.winmm().wave.callbacks.is_empty()
    }

    pub(crate) fn take_wave_callback(
        self: &Arc<Self>,
        memory: &mut GuestMemory,
        scratch: u64,
    ) -> Outcome<Option<CallbackStart>> {
        let mut winmm = self.winmm();
        let Some(notification) = winmm.wave.callbacks.pop_front() else {
            return Ok(None);
        };
        memory
            .write_u64(scratch, 0)
            .map_err(ExitReason::MemoryFault)?;
        Ok(Some(CallbackStart::Call {
            task: Box::new(WaveCallback {
                state: Arc::clone(self),
                answer: 0,
                scratch,
            }),
            entry: notification.target,
            args: callback_args(notification),
        }))
    }
}

fn callback_args(n: Notification) -> [u64; 4] {
    [n.handle, u64::from(n.message), n.instance, n.header]
}

struct WaveCallback {
    state: Arc<ServicesState>,
    answer: u64,
    scratch: u64,
}
impl CallbackTask for WaveCallback {
    fn resume(&mut self, _: u64, _: u64, memory: &mut GuestMemory) -> Outcome<CallbackStep> {
        let Some(n) = self.state.winmm().wave.callbacks.pop_front() else {
            return Ok(CallbackStep::Return(self.answer));
        };
        memory
            .write_u64(self.scratch, 0)
            .map_err(ExitReason::MemoryFault)?;
        Ok(CallbackStep::Call {
            entry: n.target,
            args: callback_args(n),
        })
    }
}

fn finish(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    scratch: u64,
    answer: u32,
) -> Outcome<CallbackStart> {
    let Some(n) = state.winmm().wave.callbacks.pop_front() else {
        return Ok(CallbackStart::Return(u64::from(answer)));
    };
    memory
        .write_u64(scratch, 0)
        .map_err(ExitReason::MemoryFault)?;
    Ok(CallbackStart::Call {
        task: Box::new(WaveCallback {
            state: Arc::clone(state),
            answer: u64::from(answer),
            scratch,
        }),
        entry: n.target,
        args: callback_args(n),
    })
}

fn read_format(memory: &GuestMemory, ptr: u64) -> Option<PcmFormat> {
    if ptr == 0 {
        return None;
    }
    let mut data = [0; 16];
    memory.read_bytes(ptr, &mut data).ok()?;
    let short = |i| u16::from_le_bytes([data[i], data[i + 1]]);
    let long = |i| u32::from_le_bytes(data[i..i + 4].try_into().unwrap());
    let mut tag = short(0);
    let bits = short(14);
    if tag == 0xfffe {
        let mut extension = [0_u8; 24];
        memory
            .read_bytes(ptr.checked_add(16)?, &mut extension)
            .ok()?;
        let cb_size = u16::from_le_bytes(extension[..2].try_into().ok()?);
        let valid_bits = u16::from_le_bytes(extension[2..4].try_into().ok()?);
        if cb_size < 22
            || valid_bits != bits
            || extension[10..24] != [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]
        {
            return None;
        }
        tag = u16::from_le_bytes(extension[8..10].try_into().ok()?);
    }
    let encoding = match (tag, bits) {
        (1, 8) => PcmEncoding::U8,
        (1, 16) => PcmEncoding::I16,
        (1, 24) => PcmEncoding::I24,
        (1, 32) => PcmEncoding::I32,
        (3, 32) => PcmEncoding::F32,
        _ => return None,
    };
    if !matches!(short(2), 1 | 2) {
        return None;
    }
    let format = PcmFormat::new(short(2), long(4), encoding).ok()?;
    (short(12) as usize == format.block_align()
        && long(8) == format.sample_rate.checked_mul(short(12) as u32)?)
    .then_some(format)
}

fn valid_device(id: u64) -> bool {
    matches!(id, 0 | 0xffff_ffff | u64::MAX)
}

#[allow(clippy::too_many_arguments)]
fn open(
    state: &ServicesState,
    memory: &mut GuestMemory,
    input: bool,
    out: u64,
    id: u64,
    format: u64,
    callback: u64,
    instance: u64,
    flags: u32,
) -> u32 {
    if !valid_device(id) {
        return BAD_DEVICE;
    }
    if format == 0 {
        return INVALID;
    }
    let Some(format) = read_format(memory, format) else {
        return BAD_FORMAT;
    };
    let kind = match flags & 0x70000 {
        0 => NotificationKind::None,
        0x10000 => NotificationKind::Window,
        0x20000 => NotificationKind::Thread,
        0x30000 => NotificationKind::Function,
        0x50000 => NotificationKind::Event,
        _ => return INVALID,
    };
    if flags & !0x70001 != 0 {
        return NOT_SUPPORTED;
    }
    if flags & 1 != 0 {
        return 0;
    }
    if out == 0
        || !memory.can_write(out, 8)
        || (!matches!(kind, NotificationKind::None) && callback == 0)
    {
        return INVALID;
    }
    if matches!(kind, NotificationKind::Function)
        && memory.fetch_instruction_byte(callback).is_err()
    {
        return INVALID;
    }
    if matches!(kind, NotificationKind::Event)
        && !events::resolve_event_handle(state, callback).is_ok_and(|event| event.can_modify())
    {
        return INVALID;
    }
    let mut guard = state.winmm();
    let wave = &mut guard.wave;
    if wave.devices.len() >= 16 {
        return NOMEM;
    }
    wave.next = wave.next.wrapping_add(1).max(1);
    let handle = 0x5741_0000_0000 | wave.next;
    if memory.write_u64(out, handle).is_err() {
        return INVALID;
    }
    let device = Device {
        input,
        format,
        active: !input,
        position: 0,
        last: state.clock.performance_count(),
        fraction: 0,
        render_fraction: 0,
        render_cursor: frame_at(state.clock.performance_count()),
        volume: wave.volume,
        notification: Notification {
            kind,
            target: callback,
            instance,
            handle,
            message: 0,
            header: 0,
        },
        prepared: BTreeSet::new(),
        queue: VecDeque::new(),
    };
    let notification = device.notify(0, 0);
    wave.devices.insert(handle, device);
    if !signal(state, wave, notification) {
        wave.devices.remove(&handle);
        let _ = memory.write_u64(out, 0);
        return INVALID;
    }
    0
}

fn header_op(
    context: &mut ServiceContext<'_>,
    input: bool,
    handle: u64,
    header: u64,
    size: u32,
    prepare: bool,
) -> Outcome<u32> {
    pump_wave(context.state, context.memory)?;
    let mut guard = context.state.winmm();
    if guard
        .wave
        .devices
        .iter()
        .any(|(&owner, device)| owner != handle && device.prepared.contains(&header))
    {
        return Ok(INVALID);
    }
    let Some(device) = guard
        .wave
        .devices
        .get_mut(&handle)
        .filter(|d| d.input == input)
    else {
        return Ok(INVALID_HANDLE);
    };
    if size < HDR_SIZE as u32 || !context.memory.can_write(header, HDR_SIZE) {
        return Ok(INVALID);
    }
    let Some(flags) = flags(context.memory, header) else {
        return Ok(INVALID);
    };
    if device.queue.iter().any(|b| b.header == header) {
        return Ok(STILL_PLAYING);
    }
    if prepare {
        let Ok(data) = context.memory.read_u64(header) else {
            return Ok(INVALID);
        };
        let Ok(length) = context.memory.read_u32(header + 8) else {
            return Ok(INVALID);
        };
        let length = length as usize;
        if data == 0
            || length == 0
            || length > MAX_BUFFER
            || !length.is_multiple_of(device.format.block_align())
            || (input && !context.memory.can_write(data, length))
            || (!input && !context.memory.can_read(data, length))
        {
            return Ok(INVALID);
        }
        if device.prepared.len() >= MAX_HEADERS && !device.prepared.contains(&header) {
            return Ok(NOMEM);
        }
        device.prepared.insert(header);
    } else {
        device.prepared.remove(&header);
    }
    let flags = if prepare {
        flags | PREPARED
    } else {
        flags & !PREPARED
    };
    context
        .memory
        .write_u32(header + 24, flags)
        .map_err(ExitReason::MemoryFault)?;
    Ok(0)
}

fn enqueue(
    state: &ServicesState,
    memory: &mut GuestMemory,
    input: bool,
    handle: u64,
    header: u64,
    size: u32,
) -> u32 {
    let mut guard = state.winmm();
    let Some(device) = guard
        .wave
        .devices
        .get_mut(&handle)
        .filter(|d| d.input == input)
    else {
        return INVALID_HANDLE;
    };
    if size < HDR_SIZE as u32 || !memory.can_write(header, HDR_SIZE) {
        return INVALID;
    }
    let Some(flags) = flags(memory, header) else {
        return INVALID;
    };
    if !device.prepared.contains(&header) || flags & PREPARED == 0 {
        return UNPREPARED;
    }
    if device.queue.iter().any(|b| b.header == header) {
        return STILL_PLAYING;
    }
    if flags & 12 != 0 {
        return NOT_SUPPORTED;
    }
    let Ok(data) = memory.read_u64(header) else {
        return INVALID;
    };
    let Ok(length) = memory.read_u32(header + 8) else {
        return INVALID;
    };
    let length = length as usize;
    if length == 0 || length > MAX_BUFFER || !length.is_multiple_of(device.format.block_align()) {
        return INVALID;
    }
    if device
        .queue
        .iter()
        .map(|buffer| buffer.bytes.len())
        .sum::<usize>()
        + length
        > 4 * MAX_BUFFER
    {
        return NOMEM;
    }
    let mut bytes = vec![
        if device.format.encoding == PcmEncoding::U8 {
            128
        } else {
            0
        };
        length
    ];
    if input {
        if !memory.can_write(data, length) || memory.write_u32(header + 12, 0).is_err() {
            return INVALID;
        }
    } else if memory.read_bytes(data, &mut bytes).is_err() {
        return INVALID;
    }
    if !input
        && device.format.encoding == PcmEncoding::F32
        && bytes
            .as_chunks::<4>()
            .0
            .iter()
            .any(|sample| !f32::from_le_bytes(*sample).is_finite())
    {
        return INVALID;
    }
    if memory
        .write_u32(header + 24, (flags | INQUEUE | PREPARED) & !DONE)
        .is_err()
    {
        return INVALID;
    }
    if device.queue.is_empty() {
        device.render_cursor = frame_at(device.last);
        device.fraction = 0;
        device.render_fraction = 0;
    }
    device.queue.push_back(Queued {
        header,
        data,
        bytes,
        offset: 0,
    });
    0
}

#[derive(Clone, Copy)]
enum Command {
    Close,
    Pause,
    Restart,
    Reset,
    Stop,
}
fn command(
    state: &ServicesState,
    memory: &mut GuestMemory,
    input: bool,
    handle: u64,
    command: Command,
) -> Outcome<u32> {
    let mut guard = state.winmm();
    let wave = &mut guard.wave;
    let Some(device) = wave.devices.get_mut(&handle).filter(|d| d.input == input) else {
        return Ok(INVALID_HANDLE);
    };
    let mut notifications = Vec::new();
    match command {
        Command::Close => {
            if !device.queue.is_empty() {
                return Ok(STILL_PLAYING);
            }
            notifications.push(device.notify(1, 0));
            wave.devices.remove(&handle);
        }
        Command::Pause => device.active = false,
        Command::Restart => {
            if !device.active {
                device.render_cursor = frame_at(state.clock.performance_count());
            }
            device.active = true;
            device.last = state.clock.performance_count();
        }
        Command::Stop => {
            let was_active = device.active;
            device.active = false;
            if was_active && let Some(buffer) = device.queue.pop_front() {
                notifications.push(complete(memory, device, &buffer)?);
            }
        }
        Command::Reset => {
            while let Some(buffer) = device.queue.pop_front() {
                notifications.push(complete(memory, device, &buffer)?);
            }
            device.position = 0;
            device.fraction = 0;
            device.render_fraction = 0;
            device.render_cursor = frame_at(state.clock.performance_count());
            device.active = !input;
        }
    }
    for n in notifications {
        signal(state, wave, n);
    }
    Ok(0)
}

fn get_position(
    state: &ServicesState,
    memory: &mut GuestMemory,
    input: bool,
    handle: u64,
    time: u64,
    size: u32,
) -> u32 {
    let guard = state.winmm();
    let Some(device) = guard.wave.devices.get(&handle).filter(|d| d.input == input) else {
        return INVALID_HANDLE;
    };
    if size < 12 || !memory.can_write(time, 12) {
        return INVALID;
    }
    let Ok(kind) = memory.read_u32(time) else {
        return INVALID;
    };
    let (kind, value): (u32, u64) = match kind {
        4 => (
            4,
            device
                .position
                .saturating_mul(device.format.block_align() as u64),
        ),
        2 => (2, device.position),
        _ => (
            1,
            device.position.saturating_mul(1000) / u64::from(device.format.sample_rate),
        ),
    };
    let mut bytes = [0; 12];
    bytes[..4].copy_from_slice(&kind.to_le_bytes());
    bytes[4..8].copy_from_slice(&(value as u32).to_le_bytes());
    if memory.write_bytes(time, &bytes).is_ok() {
        0
    } else {
        INVALID
    }
}

fn caps(
    context: &mut ServiceContext<'_>,
    input: bool,
    wide: bool,
    id: u64,
    out: u64,
    size: u32,
) -> Outcome<u32> {
    if !valid_device(id)
        && !context
            .state
            .winmm()
            .wave
            .devices
            .get(&id)
            .is_some_and(|d| d.input == input)
    {
        return Ok(BAD_DEVICE);
    }
    let name_size = if wide { 64 } else { 32 };
    let length = 8 + name_size + 8 + usize::from(!input) * 4;
    let mut bytes = vec![0; length];
    bytes[4..8].copy_from_slice(&0x100_u32.to_le_bytes());
    let name = if input {
        "Xenora synthetic capture"
    } else {
        "Xenora synthetic stereo"
    };
    if wide {
        for (i, c) in name.encode_utf16().enumerate() {
            bytes[8 + i * 2..10 + i * 2].copy_from_slice(&c.to_le_bytes());
        }
    } else {
        bytes[8..8 + name.len()].copy_from_slice(name.as_bytes());
    }
    let offset = 8 + name_size;
    bytes[offset..offset + 4].copy_from_slice(&0x000f_ffff_u32.to_le_bytes());
    bytes[offset + 4..offset + 6].copy_from_slice(&2_u16.to_le_bytes());
    if !input {
        bytes[offset + 8..offset + 12].copy_from_slice(&12_u32.to_le_bytes());
    }
    let length = length.min(size as usize);
    if length == 0 || !context.memory.can_write(out, length) {
        return Ok(INVALID);
    }
    context
        .memory
        .write_bytes(out, &bytes[..length])
        .map_err(ExitReason::MemoryFault)?;
    Ok(0)
}

pub(crate) fn wave_out_set_volume(
    context: &mut ServiceContext<'_>,
    handle: u64,
    volume: u32,
) -> Outcome<u32> {
    pump_wave(context.state, context.memory)?;
    let mut guard = context.state.winmm();
    if valid_device(handle) {
        guard.wave.volume = volume;
        for device in guard.wave.devices.values_mut().filter(|d| !d.input) {
            device.volume = volume;
        }
    } else if let Some(device) = guard.wave.devices.get_mut(&handle).filter(|d| !d.input) {
        device.volume = volume;
    } else {
        return Ok(INVALID_HANDLE);
    }
    Ok(0)
}
pub(crate) fn wave_out_get_volume(
    context: &mut ServiceContext<'_>,
    handle: u64,
    volume: u64,
) -> Outcome<u32> {
    let guard = context.state.winmm();
    let value = if valid_device(handle) {
        guard.wave.volume
    } else if let Some(device) = guard.wave.devices.get(&handle).filter(|d| !d.input) {
        device.volume
    } else {
        return Ok(INVALID_HANDLE);
    };
    if context.memory.write_u32(volume, value).is_err() {
        return Ok(INVALID);
    }
    Ok(0)
}

fn error_text(
    context: &mut ServiceContext<'_>,
    wide: bool,
    error: u32,
    text: u64,
    count: u32,
) -> Outcome<u32> {
    let message = match error {
        0 => "No error",
        2 => "Invalid device identifier",
        5 => "Invalid handle",
        7 => "Out of memory",
        8 => "Not supported",
        11 => "Invalid parameter",
        32 => "Unsupported wave format",
        33 => "Buffers still queued",
        34 => "Buffer not prepared",
        _ => return Ok(9),
    };
    if count == 0 {
        return Ok(INVALID);
    }
    let length = message.len().min(count as usize - 1);
    let bytes = if wide {
        message[..length]
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    } else {
        message.as_bytes()[..length]
            .iter()
            .copied()
            .chain([0])
            .collect()
    };
    if context.memory.write_bytes(text, &bytes).is_err() {
        return Ok(INVALID);
    }
    Ok(0)
}

pub(crate) fn wave_out_get_dev_caps_a(
    context: &mut ServiceContext<'_>,
    device: u64,
    caps_ptr: u64,
    size: u32,
) -> Outcome<u32> {
    caps(context, false, false, device, caps_ptr, size)
}

pub(crate) fn wave_out_get_dev_caps_w(
    context: &mut ServiceContext<'_>,
    device: u64,
    caps_ptr: u64,
    size: u32,
) -> Outcome<u32> {
    caps(context, false, true, device, caps_ptr, size)
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn wave_out_open(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    out: u64,
    device: u64,
    format: u64,
    callback: u64,
    instance: u64,
    flags: u32,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = open(
        state, memory, false, out, device, format, callback, instance, flags,
    );
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_out_prepare_header(
    context: &mut ServiceContext<'_>,
    handle: u64,
    header: u64,
    size: u32,
) -> Outcome<u32> {
    header_op(context, false, handle, header, size, true)
}
pub(crate) fn wave_out_unprepare_header(
    context: &mut ServiceContext<'_>,
    handle: u64,
    header: u64,
    size: u32,
) -> Outcome<u32> {
    header_op(context, false, handle, header, size, false)
}
pub(crate) fn wave_out_close(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = command(state, memory, false, handle, Command::Close)?;
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_out_reset(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = command(state, memory, false, handle, Command::Reset)?;
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_out_pause(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = command(state, memory, false, handle, Command::Pause)?;
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_out_restart(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = command(state, memory, false, handle, Command::Restart)?;
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_out_write(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
    header: u64,
    size: u32,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = enqueue(state, memory, false, handle, header, size);
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_out_get_position(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
    time: u64,
    size: u32,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = get_position(state, memory, false, handle, time, size);
    finish(state, memory, scratch, result)
}

pub(crate) fn wave_in_get_dev_caps_a(
    context: &mut ServiceContext<'_>,
    device: u64,
    caps_ptr: u64,
    size: u32,
) -> Outcome<u32> {
    caps(context, true, false, device, caps_ptr, size)
}

pub(crate) fn wave_in_get_dev_caps_w(
    context: &mut ServiceContext<'_>,
    device: u64,
    caps_ptr: u64,
    size: u32,
) -> Outcome<u32> {
    caps(context, true, true, device, caps_ptr, size)
}
#[allow(clippy::too_many_arguments)]
pub(crate) fn wave_in_open(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    out: u64,
    device: u64,
    format: u64,
    callback: u64,
    instance: u64,
    flags: u32,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = open(
        state, memory, true, out, device, format, callback, instance, flags,
    );
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_in_prepare_header(
    context: &mut ServiceContext<'_>,
    handle: u64,
    header: u64,
    size: u32,
) -> Outcome<u32> {
    header_op(context, true, handle, header, size, true)
}
pub(crate) fn wave_in_unprepare_header(
    context: &mut ServiceContext<'_>,
    handle: u64,
    header: u64,
    size: u32,
) -> Outcome<u32> {
    header_op(context, true, handle, header, size, false)
}
pub(crate) fn wave_in_close(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = command(state, memory, true, handle, Command::Close)?;
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_in_reset(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = command(state, memory, true, handle, Command::Reset)?;
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_in_start(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = command(state, memory, true, handle, Command::Restart)?;
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_in_stop(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = command(state, memory, true, handle, Command::Stop)?;
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_in_add_buffer(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
    header: u64,
    size: u32,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = enqueue(state, memory, true, handle, header, size);
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_in_get_position(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _teb: u64,
    scratch: u64,
    handle: u64,
    time: u64,
    size: u32,
) -> Outcome<CallbackStart> {
    pump_wave(state, memory)?;
    let result = get_position(state, memory, true, handle, time, size);
    finish(state, memory, scratch, result)
}
pub(crate) fn wave_out_get_error_text_a(
    context: &mut ServiceContext<'_>,
    error: u32,
    text: u64,
    count: u32,
) -> Outcome<u32> {
    error_text(context, false, error, text, count)
}
pub(crate) fn wave_out_get_error_text_w(
    context: &mut ServiceContext<'_>,
    error: u32,
    text: u64,
    count: u32,
) -> Outcome<u32> {
    error_text(context, true, error, text, count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryPermissions;
    use crate::services::{Clock, MockClock};

    fn queue_output(
        state: &Arc<ServicesState>,
        memory: &mut GuestMemory,
        base: u64,
        frames: usize,
        sample: [i16; 2],
    ) {
        let format = base;
        let output = base + 0x20;
        let header = base + 0x40;
        let data = base + 0x100;
        // Stereo PCM at the 48 kHz endpoint rate, 192000 bytes per second.
        memory
            .write_bytes(
                format,
                &[1, 0, 2, 0, 0x80, 0xbb, 0, 0, 0, 0xee, 2, 0, 4, 0, 16, 0],
            )
            .unwrap();
        let frame: Vec<u8> = sample.into_iter().flat_map(i16::to_le_bytes).collect();
        memory.write_bytes(data, &frame.repeat(frames)).unwrap();
        memory.write_u64(header, data).unwrap();
        memory.write_u32(header + 8, (frames * 4) as u32).unwrap();
        pump_wave(state, memory).unwrap();
        assert_eq!(open(state, memory, false, output, 0, format, 0, 0, 0), 0);
        let handle = memory.read_u64(output).unwrap();
        let mut context = ServiceContext {
            state,
            teb: 0,
            memory,
        };
        assert_eq!(
            header_op(&mut context, false, handle, header, HDR_SIZE as u32, true).unwrap(),
            0
        );
        assert_eq!(
            enqueue(state, memory, false, handle, header, HDR_SIZE as u32),
            0
        );
    }

    #[test]
    fn staggered_wave_outputs_align_to_absolute_periods() {
        let clock = Arc::new(MockClock::new(0));
        let state = Arc::new(ServicesState::new(Arc::clone(&clock) as Arc<dyn Clock>));
        let mut memory = GuestMemory::new();
        memory
            .map_region(0x1000, 0x5000, MemoryPermissions::READ_WRITE)
            .unwrap();
        queue_output(&state, &mut memory, 0x1000, 720, [8192, -8192]);
        clock.advance(50_000);
        queue_output(&state, &mut memory, 0x3000, 480, [-4096, 8192]);
        // A late pump at 15ms must preserve a 5ms overlap for the next period.
        clock.advance(100_000);
        let first = state.drain_wave_pcm(&mut memory, 480, 100_000).unwrap();
        assert_eq!(&first[..480], &[0.25, -0.25].repeat(240));
        assert_eq!(&first[480..], &[0.125, 0.0].repeat(240));
        clock.advance(50_000);
        let second = state.drain_wave_pcm(&mut memory, 480, 200_000).unwrap();
        assert_eq!(&second[..480], &[0.125, 0.0].repeat(240));
        assert_eq!(&second[480..], &[0.0; 480]);
        assert!(!state.has_started_wave());
    }
}
