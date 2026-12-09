// SPDX-License-Identifier: GPL-3.0-or-later

//! Windows Multimedia (`winmm.dll`).
//!
//! The service covers four documented surfaces of `mmsystem.h`:
//!
//! - MIDI output through one port-class device. Short messages are parsed into
//!   the note, program and controller state the functions that follow observe,
//!   and long messages carry a `MIDIHDR` buffer through the prepared, queued
//!   and done states. No MIDI hardware exists, so no message leaves the guest.
//! - A mixer with one destination line (`Speakers`) and one source line
//!   (`Wave out`), each with a volume and a mute control. The volume scales the
//!   audio this service renders into the device queue.
//! - MCI through the command-string interface, for the `waveaudio` and
//!   `sequencer` device types. A `waveaudio` device decodes its file through
//!   the codecs of `xenora-audio-codecs`; a `sequencer` device reads the tempo
//!   map of a Standard MIDI File to answer its length.
//! - `PlaySound` and `sndPlaySound`, from a file on the synthetic drive or from
//!   a RIFF image in guest memory.
//!
//! Every sound is rendered to 48 kHz stereo, the rate of the mixer output in
//! `xenora-audio`, and waits in one device queue. The host drains it with
//! [`crate::services::ServicesState::drain_winmm_pcm`]. Nothing here has been
//! compared with a Windows machine.

pub(crate) mod mci;
pub(crate) mod midi;
pub(crate) mod mixer;
pub(crate) mod playsound;
pub(crate) mod wav;

use std::collections::{BTreeMap, VecDeque};

use crate::memory::{GuestMemory, MemoryError};

/// Output rate of the device queue, shared with the mixer of `xenora-audio`.
pub(crate) const DEVICE_RATE: u32 = 48_000;
/// Interleaved channels of the device queue.
pub(crate) const DEVICE_CHANNELS: usize = 2;
/// Longest sound the device queue accepts, in frames: ten seconds.
pub(crate) const MAX_DEVICE_FRAMES: usize = DEVICE_RATE as usize * 10;

/// `MMSYSERR_*` codes from `mmsystem.h`.
pub(crate) const MMSYSERR_NOERROR: u32 = 0;
pub(crate) const MMSYSERR_BADDEVICEID: u32 = 2;
pub(crate) const MMSYSERR_INVALHANDLE: u32 = 5;
pub(crate) const MMSYSERR_NOTSUPPORTED: u32 = 8;
pub(crate) const MMSYSERR_INVALFLAG: u32 = 10;
pub(crate) const MMSYSERR_INVALPARAM: u32 = 11;

/// `WAVERR_*` codes from `mmsystem.h`.
pub(crate) const WAVERR_BADFORMAT: u32 = 32;

/// `MIDIERR_*` codes from `mmsystem.h`.
pub(crate) const MIDIERR_UNPREPARED: u32 = 64;
pub(crate) const MIDIERR_STILLPLAYING: u32 = 65;

/// `MIXERR_*` codes from `mmsystem.h`.
pub(crate) const MIXERR_INVALLINE: u32 = 1024;
pub(crate) const MIXERR_INVALCONTROL: u32 = 1025;
pub(crate) const MIXERR_INVALVALUE: u32 = 1026;

/// The one mixer device and the one MIDI output port.
pub(crate) const DEVICE_COUNT: u32 = 1;
/// `WAVE_MAPPER` and `MIDI_MAPPER`: the unsigned device identifier `-1`.
pub(crate) const MAPPER: u64 = 0xFFFF_FFFF;

/// A note the guest started and has not released.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ActiveNote {
    pub channel: u8,
    pub key: u8,
}

/// One open MIDI output stream.
#[derive(Clone, Debug, Default)]
pub(crate) struct MidiStream {
    /// Active notes, ordered by channel then key.
    pub notes: Vec<ActiveNote>,
    /// The program selected on each channel, `0` to `127`.
    pub programs: [u8; 16],
    /// The pitch wheel value of each channel, centred on `8192`.
    pub bends: [u16; 16],
    /// The 16-bit left and right volume words of the stream.
    pub volume: u32,
    /// Every short message the stream accepted, in order.
    pub messages: Vec<u32>,
    /// The system-exclusive payloads of the long messages, in order.
    pub exclusive: Vec<Vec<u8>>,
}

impl MidiStream {
    fn new() -> Self {
        Self {
            volume: u32::MAX,
            ..Self::default()
        }
    }

    /// Apply one short message. The caller has validated the status byte.
    pub(super) fn apply(&mut self, message: u32) {
        self.messages.push(message);
        let status = (message & 0xFF) as u8;
        let first = ((message >> 8) & 0x7F) as u8;
        let second = ((message >> 16) & 0x7F) as u8;
        let channel = usize::from(status & 0x0F);
        match status & 0xF0 {
            0x80 => self.release(channel, first),
            0x90 => {
                if second == 0 {
                    self.release(channel, first);
                } else {
                    self.press(channel, first);
                }
            }
            0xB0 => match first {
                // All sound off and all notes off are the documented controller
                // numbers 120 and 123.
                120 | 123 => self
                    .notes
                    .retain(|note| usize::from(note.channel) != channel),
                _ => {}
            },
            0xC0 => self.programs[channel] = first,
            0xE0 => self.bends[channel] = u16::from(first) | (u16::from(second) << 7),
            _ => {}
        }
    }

    fn press(&mut self, channel: usize, key: u8) {
        let note = ActiveNote {
            channel: channel as u8,
            key,
        };
        if !self.notes.contains(&note) {
            self.notes.push(note);
            self.notes.sort_unstable();
        }
    }

    fn release(&mut self, channel: usize, key: u8) {
        self.notes
            .retain(|note| note.channel != channel as u8 || note.key != key);
    }
}

/// What an open MCI device plays.
pub(crate) enum MciKind {
    /// A decoded wave file at the device rate, interleaved.
    Wave(Vec<f32>),
    /// A Standard MIDI File, kept for its tempo map only.
    Sequence { length_ms: u64 },
}

impl MciKind {
    pub(crate) fn length_ms(&self) -> u64 {
        match self {
            Self::Wave(pcm) => {
                (pcm.len() / DEVICE_CHANNELS) as u64 * 1_000 / u64::from(DEVICE_RATE)
            }
            Self::Sequence { length_ms } => *length_ms,
        }
    }
}

/// One open MCI device.
pub(crate) struct MciDevice {
    pub alias: String,
    pub element: String,
    pub kind: MciKind,
    /// One of the `MCI_MODE_*` constants.
    pub mode: u32,
    /// Where the next command starts, in milliseconds.
    pub position_ms: u64,
}

/// The mixer device state of the process.
pub(crate) struct Winmm {
    pub midi: Vec<Option<MidiStream>>,
    pub mixers: Vec<Option<()>>,
    pub devices: BTreeMap<u32, MciDevice>,
    pub next_device: u32,
    /// Rendered 48 kHz stereo frames waiting for the host.
    playback: VecDeque<f32>,
    /// Left and right volume, `0` to `65535`.
    pub left: u16,
    pub right: u16,
    pub mute: bool,
    /// How many messages each stream accepted, for the host diagnostics.
    pub midi_messages: u64,
}

impl Default for Winmm {
    fn default() -> Self {
        Self {
            midi: Vec::new(),
            mixers: Vec::new(),
            devices: BTreeMap::new(),
            next_device: 1,
            playback: VecDeque::new(),
            left: u16::MAX,
            right: u16::MAX,
            mute: false,
            midi_messages: 0,
        }
    }
}

impl Winmm {
    /// The gain of one channel, from the mixer volume and the mute switch.
    fn gain(&self, channel: usize) -> f32 {
        if self.mute {
            return 0.0;
        }
        let code = if channel == 0 { self.left } else { self.right };
        f32::from(code) / f32::from(u16::MAX)
    }

    /// Append a rendered sound to the device queue. A sound that does not fit
    /// in the ten seconds the queue holds replaces nothing and is refused.
    pub(crate) fn enqueue(&mut self, pcm: &[f32]) -> bool {
        if self.playback.len() + pcm.len() > MAX_DEVICE_FRAMES * DEVICE_CHANNELS {
            return false;
        }
        for (index, sample) in pcm.iter().enumerate() {
            self.playback
                .push_back(sample * self.gain(index % DEVICE_CHANNELS));
        }
        true
    }

    /// Take at most `frames` stereo frames from the queue.
    pub(crate) fn drain(&mut self, frames: usize) -> Vec<f32> {
        let wanted = frames.saturating_mul(DEVICE_CHANNELS);
        let take = wanted.min(self.playback.len());
        self.playback.drain(..take).collect()
    }

    /// Drop the queued sound, as `SND_PURGE` and `mci stop` do.
    pub(crate) fn purge(&mut self) {
        self.playback.clear();
    }

    /// Whether a sound is still waiting in the queue.
    pub(crate) fn is_playing(&self) -> bool {
        !self.playback.is_empty()
    }

    /// The active notes of every open stream, ordered.
    pub(crate) fn active_notes(&self) -> Vec<ActiveNote> {
        let mut notes: Vec<ActiveNote> = self
            .midi
            .iter()
            .filter_map(Option::as_ref)
            .flat_map(|stream| stream.notes.iter().copied())
            .collect();
        notes.sort_unstable();
        notes.dedup();
        notes
    }

    /// Run `f` with the stream behind a handle, or fail with the documented
    /// invalid-handle code.
    pub(crate) fn with_midi<T>(
        &mut self,
        handle: u64,
        f: impl FnOnce(&mut MidiStream) -> Result<T, u32>,
    ) -> Result<T, u32> {
        let index = usize::try_from(handle.wrapping_sub(1)).map_err(|_| MMSYSERR_INVALHANDLE)?;
        let stream = self
            .midi
            .get_mut(index)
            .and_then(Option::as_mut)
            .ok_or(MMSYSERR_INVALHANDLE)?;
        f(stream)
    }

    /// Validate a mixer object handle. The documented `MIXER_OBJECTF_HMIXER`
    /// flag marks a handle; either form names one of the open mixers.
    pub(crate) fn check_mixer(&self, handle: u64) -> Result<(), u32> {
        let index = usize::try_from(handle & 0xFFFF).map_err(|_| MMSYSERR_INVALHANDLE)?;
        match index.checked_sub(1).and_then(|slot| self.mixers.get(slot)) {
            Some(Some(())) => Ok(()),
            _ => Err(MMSYSERR_INVALHANDLE),
        }
    }

    /// Allocate a slot for a stream, returning its handle.
    pub(crate) fn add_midi(&mut self, stream: MidiStream) -> u64 {
        if let Some(index) = self.midi.iter().position(Option::is_none) {
            self.midi[index] = Some(stream);
            return index as u64 + 1;
        }
        self.midi.push(Some(stream));
        self.midi.len() as u64
    }

    /// Allocate a slot for a mixer, returning its handle.
    pub(crate) fn add_mixer(&mut self) -> u64 {
        if let Some(index) = self.mixers.iter().position(Option::is_none) {
            self.mixers[index] = Some(());
            return index as u64 + 1;
        }
        self.mixers.push(Some(()));
        self.mixers.len() as u64
    }
}

/// Read a NUL-terminated UTF-16 string from guest memory. `max` bounds the
/// characters read, and a string without a terminator inside the bound fails.
pub(crate) fn read_wide(memory: &GuestMemory, address: u64, max: usize) -> Result<String, u32> {
    if address == 0 {
        return Err(MMSYSERR_INVALPARAM);
    }
    let mut units = Vec::new();
    for index in 0..max {
        let at = address + index as u64 * 2;
        let unit = memory.read_u16(at).map_err(|_| MMSYSERR_INVALPARAM)?;
        if unit == 0 {
            return Ok(String::from_utf16_lossy(&units));
        }
        units.push(unit);
    }
    Err(MMSYSERR_INVALPARAM)
}

/// Read a NUL-terminated narrow string from guest memory.
pub(crate) fn read_ascii(memory: &GuestMemory, address: u64, max: usize) -> Result<String, u32> {
    if address == 0 {
        return Err(MMSYSERR_INVALPARAM);
    }
    let mut bytes = Vec::new();
    for index in 0..max {
        let byte = memory.read_u8(address + index as u64).unwrap_or(0);
        if byte == 0 {
            return Ok(String::from_utf8_lossy(&bytes).into_owned());
        }
        bytes.push(byte);
    }
    Err(MMSYSERR_INVALPARAM)
}

/// Write a UTF-16 string, terminated and truncated to `chars` units, the way a
/// capability structure holds a name.
pub(crate) fn write_wide(
    memory: &mut GuestMemory,
    address: u64,
    chars: usize,
    text: &str,
) -> Result<(), MemoryError> {
    let units: Vec<u16> = text.encode_utf16().take(chars.saturating_sub(1)).collect();
    for index in 0..chars {
        let unit = units.get(index).copied().unwrap_or(0);
        memory.write_u16(address + index as u64 * 2, unit)?;
    }
    Ok(())
}

/// Write a narrow string, terminated and truncated to `chars` bytes.
pub(crate) fn write_ascii(
    memory: &mut GuestMemory,
    address: u64,
    chars: usize,
    text: &str,
) -> Result<(), MemoryError> {
    let bytes: Vec<u8> = text.bytes().take(chars.saturating_sub(1)).collect();
    for index in 0..chars {
        let byte = bytes.get(index).copied().unwrap_or(0);
        memory.write_u8(address + index as u64, byte)?;
    }
    Ok(())
}

/// Write a zeroed block, so a structure the guest receives has no residue.
pub(crate) fn clear(
    memory: &mut GuestMemory,
    address: u64,
    size: usize,
) -> Result<(), MemoryError> {
    memory.write_bytes(address, &vec![0u8; size])
}
