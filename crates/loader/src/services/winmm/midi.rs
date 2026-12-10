// SPDX-License-Identifier: GPL-3.0-or-later

//! MIDI output (`mmeapi.h`).
//!
//! One port-class output device. A short message is parsed into the note,
//! program, controller and pitch state of its stream, so the documented
//! behaviour of the messages that follow - a zero-velocity note on releases a
//! note, controller 123 releases every note of a channel, a second note on does
//! not start the key twice - is the state this service keeps. Long messages
//! carry a system-exclusive payload from a `MIDIHDR` through the prepared,
//! queued and done flags of the same header.
//!
//! No MIDI hardware exists and no sound bank is loaded, so a message never
//! leaves the guest and no key sounds. That is why the device reports the
//! `MOD_MIDIPORT` technology and zero voices.

use super::{
    MAPPER, MIDIERR_STILLPLAYING, MIDIERR_UNPREPARED, MMSYSERR_BADDEVICEID, MMSYSERR_INVALFLAG,
    MMSYSERR_INVALHANDLE, MMSYSERR_INVALPARAM, MMSYSERR_NOERROR, MMSYSERR_NOTSUPPORTED, MidiStream,
    Winmm, clear, write_ascii, write_wide,
};
use crate::memory::{GuestMemory, MemoryError};

/// Size of `MIDIOUTCAPS` for a wide and for a narrow name, from `MAXPNAMELEN`
/// 32 and the field order of `mmeapi.h`: 84 and 52 bytes on Win64.
const MIDIOUTCAPS_W_SIZE: u32 = 84;
const MIDIOUTCAPS_A_SIZE: u32 = 52;
/// Characters in `szPname`.
const MAXPNAMELEN: usize = 32;
/// `MOD_MIDIPORT`: a hardware MIDI port.
const MOD_MIDIPORT: u16 = 1;
/// `MIDICAPS_VOLUME | MIDICAPS_LRVOLUME`.
const MIDICAPS_VOLUME: u32 = 0x1 | 0x2;
/// The product name the one device reports.
const DEVICE_NAME: &str = "Xenora MIDI out";

/// Size of `MIDIHDR` on Win64.
pub(crate) const MIDIHDR_SIZE: u32 = 120;
const MIDIHDR_LENGTH: u64 = 8;
const MIDIHDR_FLAGS: u64 = 24;
/// `MHDR_DONE`, `MHDR_PREPARED`, `MHDR_INQUEUE` and `MHDR_ISSTRM`.
const MHDR_DONE: u32 = 0x1;
const MHDR_PREPARED: u32 = 0x2;
const MHDR_INQUEUE: u32 = 0x4;

/// A guest `MIDIHDR`, addressed by its Win64 layout.
#[derive(Clone, Copy)]
pub(crate) struct MidiHeader {
    pub address: u64,
}

impl MidiHeader {
    /// Check the documented `cbmh` argument and read the flag word.
    pub(crate) fn open(memory: &GuestMemory, address: u64, size: u32) -> Result<Self, u32> {
        if address == 0 || size != MIDIHDR_SIZE {
            return Err(MMSYSERR_INVALPARAM);
        }
        let header = Self { address };
        header.flags(memory)?;
        Ok(header)
    }

    fn flags(&self, memory: &GuestMemory) -> Result<u32, u32> {
        memory
            .read_u32(self.address + MIDIHDR_FLAGS)
            .map_err(|_| MMSYSERR_INVALPARAM)
    }

    fn set_flags(&self, memory: &mut GuestMemory, flags: u32) -> Result<(), u32> {
        memory
            .write_u32(self.address + MIDIHDR_FLAGS, flags)
            .map_err(|_| MMSYSERR_INVALPARAM)
    }

    /// The payload of the buffer, read through its `lpData` pointer.
    fn payload(&self, memory: &GuestMemory) -> Result<Vec<u8>, u32> {
        let data = memory
            .read_u64(self.address)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        let length = memory
            .read_u32(self.address + MIDIHDR_LENGTH)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        if data == 0 || length == 0 || length > 4096 {
            return Err(MMSYSERR_INVALPARAM);
        }
        let mut payload = vec![0u8; length as usize];
        memory
            .read_bytes(data, &mut payload)
            .map_err(|_| MMSYSERR_INVALPARAM)?;
        Ok(payload)
    }
}

fn fault(error: MemoryError) -> u32 {
    let _ = error;
    MMSYSERR_INVALPARAM
}

/// `midiOutGetNumDevs`: the one port.
pub(crate) fn midi_out_get_num_devs() -> u32 {
    super::DEVICE_COUNT
}

/// `midiOutGetDevCapsA/W`.
pub(crate) fn midi_out_get_dev_caps(
    memory: &mut GuestMemory,
    device: u64,
    caps: u64,
    size: u32,
    wide: bool,
) -> u32 {
    if device != 0 && device != MAPPER {
        return MMSYSERR_BADDEVICEID;
    }
    let (required, technology) = if wide {
        (MIDIOUTCAPS_W_SIZE, 72u64)
    } else {
        (MIDIOUTCAPS_A_SIZE, 40)
    };
    if caps == 0 || size < required {
        return MMSYSERR_INVALPARAM;
    }
    if let Err(error) = clear(memory, caps, required as usize) {
        return fault(error);
    }
    let write = |memory: &mut GuestMemory, offset: u64, value: u16| {
        memory.write_u16(caps + offset, value).map_err(fault)
    };
    // wMid and wPid stay zero: no manufacturer or product identifier is
    // claimed for a device that has no hardware behind it.
    if let Err(code) = write(memory, 0, 0).and_then(|()| write(memory, 2, 0)) {
        return code;
    }
    if let Err(error) = memory.write_u32(caps + 4, 0x0001_0000) {
        return fault(error);
    }
    let name = if wide {
        write_wide(memory, caps + 8, MAXPNAMELEN, DEVICE_NAME)
    } else {
        write_ascii(memory, caps + 8, MAXPNAMELEN, DEVICE_NAME)
    };
    if let Err(error) = name {
        return fault(error);
    }
    let technology = caps + technology;
    for (offset, value) in [
        (technology, MOD_MIDIPORT),
        (technology + 2, 0),
        (technology + 4, 0),
        // The port reaches the sixteen documented MIDI channels.
        (technology + 6, 0xFFFF),
    ] {
        if let Err(error) = memory.write_u16(offset, value) {
            return fault(error);
        }
    }
    if let Err(error) = memory.write_u32(technology + 8, MIDICAPS_VOLUME) {
        return fault(error);
    }
    MMSYSERR_NOERROR
}

/// `midiOutOpen`.
pub(crate) fn midi_out_open(
    winmm: &mut Winmm,
    memory: &mut GuestMemory,
    handle_out: u64,
    device: u64,
    callback: u64,
    flags: u32,
) -> u32 {
    if device != 0 && device != MAPPER {
        return MMSYSERR_BADDEVICEID;
    }
    // Only the null callback is modelled: a callback would need a guest
    // window, task or function to notify, which this service never runs.
    if flags != 0 {
        return MMSYSERR_INVALFLAG;
    }
    if callback != 0 {
        return MMSYSERR_NOTSUPPORTED;
    }
    if handle_out == 0 {
        return MMSYSERR_INVALPARAM;
    }
    let handle = winmm.add_midi(MidiStream::new());
    if let Err(error) = memory.write_u64(handle_out, handle) {
        return fault(error);
    }
    MMSYSERR_NOERROR
}

/// `midiOutClose`.
pub(crate) fn midi_out_close(winmm: &mut Winmm, handle: u64) -> u32 {
    let index = match usize::try_from(handle.wrapping_sub(1)) {
        Ok(index) => index,
        Err(_) => return MMSYSERR_INVALHANDLE,
    };
    match winmm.midi.get_mut(index) {
        Some(slot @ Some(_)) => {
            *slot = None;
            MMSYSERR_NOERROR
        }
        _ => MMSYSERR_INVALHANDLE,
    }
}

/// `midiOutShortMsg`. The message is packed as status, first data byte and
/// second data byte, least significant byte first.
pub(crate) fn midi_out_short_msg(winmm: &mut Winmm, handle: u64, message: u32) -> u32 {
    let status = (message & 0xFF) as u8;
    let channel = status & 0xF0;
    if status < 0x80 || !(0x80..=0xEF).contains(&channel) && status < 0xF8 {
        return MMSYSERR_INVALPARAM;
    }
    let outcome = winmm.with_midi(handle, |stream| {
        stream.apply(message);
        Ok(())
    });
    match outcome {
        Ok(()) => {
            winmm.midi_messages += 1;
            MMSYSERR_NOERROR
        }
        Err(code) => code,
    }
}

/// `midiOutPrepareHeader`.
pub(crate) fn midi_out_prepare_header(
    winmm: &mut Winmm,
    memory: &mut GuestMemory,
    handle: u64,
    address: u64,
    size: u32,
) -> u32 {
    if let Err(code) = winmm.with_midi(handle, |_| Ok(())) {
        return code;
    }
    let header = match MidiHeader::open(memory, address, size) {
        Ok(header) => header,
        Err(code) => return code,
    };
    let flags = match header.flags(memory) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    match header.set_flags(memory, (flags & !MHDR_INQUEUE) | MHDR_PREPARED) {
        Ok(()) => MMSYSERR_NOERROR,
        Err(code) => code,
    }
}

/// `midiOutUnprepareHeader`.
pub(crate) fn midi_out_unprepare_header(
    winmm: &mut Winmm,
    memory: &mut GuestMemory,
    handle: u64,
    address: u64,
    size: u32,
) -> u32 {
    if let Err(code) = winmm.with_midi(handle, |_| Ok(())) {
        return code;
    }
    let header = match MidiHeader::open(memory, address, size) {
        Ok(header) => header,
        Err(code) => return code,
    };
    let flags = match header.flags(memory) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    if flags & MHDR_INQUEUE != 0 {
        return MIDIERR_STILLPLAYING;
    }
    if flags & MHDR_PREPARED == 0 {
        return MIDIERR_UNPREPARED;
    }
    match header.set_flags(memory, flags & !(MHDR_PREPARED | MHDR_DONE)) {
        Ok(()) => MMSYSERR_NOERROR,
        Err(code) => code,
    }
}

/// `midiOutLongMsg`. The documented long message of a port is one complete
/// system-exclusive message: it starts with `F0` and ends with `F7`.
pub(crate) fn midi_out_long_msg(
    winmm: &mut Winmm,
    memory: &mut GuestMemory,
    handle: u64,
    address: u64,
    size: u32,
) -> u32 {
    let header = match MidiHeader::open(memory, address, size) {
        Ok(header) => header,
        Err(code) => return code,
    };
    let flags = match header.flags(memory) {
        Ok(flags) => flags,
        Err(code) => return code,
    };
    if flags & MHDR_PREPARED == 0 {
        return MIDIERR_UNPREPARED;
    }
    if flags & MHDR_INQUEUE != 0 {
        return MIDIERR_STILLPLAYING;
    }
    let payload = match header.payload(memory) {
        Ok(payload) => payload,
        Err(code) => return code,
    };
    if payload.len() < 2 || payload[0] != 0xF0 || payload[payload.len() - 1] != 0xF7 {
        return MMSYSERR_INVALPARAM;
    }
    let outcome = winmm.with_midi(handle, |stream| {
        stream.exclusive.push(payload);
        Ok(())
    });
    match outcome {
        Ok(()) => {}
        Err(code) => return code,
    }
    winmm.midi_messages += 1;
    // The device finishes at once: without a callback there is nothing to
    // notify, so the buffer is done when the call returns.
    match header.set_flags(memory, (flags & !MHDR_INQUEUE) | MHDR_DONE | MHDR_PREPARED) {
        Ok(()) => MMSYSERR_NOERROR,
        Err(code) => code,
    }
}

/// `midiOutReset`. Every note the stream still holds is released, as the
/// documented all-notes-off reset does.
pub(crate) fn midi_out_reset(winmm: &mut Winmm, handle: u64) -> u32 {
    match winmm.with_midi(handle, |stream| {
        stream.notes.clear();
        Ok(())
    }) {
        Ok(()) => MMSYSERR_NOERROR,
        Err(code) => code,
    }
}

/// `midiOutGetVolume`.
pub(crate) fn midi_out_get_volume(
    winmm: &mut Winmm,
    memory: &mut GuestMemory,
    handle: u64,
    output: u64,
) -> u32 {
    if output == 0 {
        return MMSYSERR_INVALPARAM;
    }
    let volume = match winmm.with_midi(handle, |stream| Ok(stream.volume)) {
        Ok(volume) => volume,
        Err(code) => return code,
    };
    match memory.write_u32(output, volume) {
        Ok(()) => MMSYSERR_NOERROR,
        Err(error) => fault(error),
    }
}

/// `midiOutSetVolume`.
pub(crate) fn midi_out_set_volume(winmm: &mut Winmm, handle: u64, volume: u32) -> u32 {
    match winmm.with_midi(handle, |stream| {
        stream.volume = volume;
        Ok(())
    }) {
        Ok(()) => MMSYSERR_NOERROR,
        Err(code) => code,
    }
}

/// `midiOutGetID`.
pub(crate) fn midi_out_get_id(
    winmm: &mut Winmm,
    memory: &mut GuestMemory,
    handle: u64,
    output: u64,
) -> u32 {
    if output == 0 {
        return MMSYSERR_INVALPARAM;
    }
    if let Err(code) = winmm.with_midi(handle, |_| Ok(())) {
        return code;
    }
    match memory.write_u32(output, 0) {
        Ok(()) => MMSYSERR_NOERROR,
        Err(error) => fault(error),
    }
}
