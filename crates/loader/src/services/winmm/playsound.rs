// SPDX-License-Identifier: GPL-3.0-or-later

//! `PlaySound` and `sndPlaySound` (`playsoundapi.h`).
//!
//! A sound is a RIFF image in guest memory, named by `SND_MEMORY`, a file on
//! the synthetic drive, or a `WAVE` resource of an admitted guest image, named
//! by `SND_RESOURCE` together with its module handle. It decodes through
//! [`super::wav`] and joins the device queue, so the guest hears it through the
//! same mixer volume as every other sound of the process.
//!
//! The flags this service does not model are refused, not ignored: a sound
//! name that is not a file (`SND_ALIAS`) needs the system sound table.
//! `SND_LOOP` repeats until the ten-second device queue is full, and
//! `SND_PURGE` empties it.

use super::{MMSYSERR_INVALPARAM, Winmm};
use crate::memory::{GuestMemory, MemoryError};
use crate::services::ServicesState;

const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_MEMORY: u32 = 0x0004;
const SND_LOOP: u32 = 0x0008;
const SND_NOSTOP: u32 = 0x0010;
const SND_PURGE: u32 = 0x0040;
const SND_FILENAME: u32 = 0x0002_0000;
const SND_RESOURCE: u32 = 0x0004_0004;

/// The longest name read from the guest.
const MAX_NAME: usize = 1024;

fn fault(error: MemoryError) -> u32 {
    let _ = error;
    MMSYSERR_INVALPARAM
}

/// Read the RIFF image a `SND_MEMORY` pointer names. The image length is the
/// size its own `RIFF` header declares.
fn image(memory: &GuestMemory, address: u64) -> Result<Vec<u8>, u32> {
    if address == 0 {
        return Err(MMSYSERR_INVALPARAM);
    }
    let mut header = [0u8; 12];
    memory.read_bytes(address, &mut header).map_err(fault)?;
    let total = super::wav::declared_length(&header).ok_or(MMSYSERR_INVALPARAM)?;
    let mut bytes = vec![0u8; total];
    memory.read_bytes(address, &mut bytes).map_err(fault)?;
    Ok(bytes)
}

/// Load the bytes a call names: an image in guest memory or a file.
fn load(
    services: &ServicesState,
    memory: &GuestMemory,
    sound: u64,
    flags: u32,
    wide: bool,
) -> Result<Vec<u8>, u32> {
    if flags & SND_MEMORY != 0 {
        return image(memory, sound);
    }
    let name = if wide {
        super::read_wide(memory, sound, MAX_NAME)
    } else {
        super::read_ascii(memory, sound, MAX_NAME)
    }
    .map_err(|_| MMSYSERR_INVALPARAM)?;
    services.file_contents(&name).ok_or(MMSYSERR_INVALPARAM)
}

/// `PlaySoundA/W`. Returns `true` when the sound was accepted for playback.
pub(crate) fn play_sound(
    winmm: &mut Winmm,
    services: &ServicesState,
    memory: &GuestMemory,
    sound: u64,
    module: u64,
    flags: u32,
    wide: bool,
) -> bool {
    // A purge names no sound and empties the device.
    if flags & SND_PURGE != 0 {
        winmm.purge();
        return true;
    }
    // A null name stops whatever plays, as the documented call does.
    if sound == 0 {
        winmm.purge();
        return true;
    }
    // A module handle belongs to a resource request; without one the call
    // names a file, an image or an alias.
    if flags & SND_RESOURCE != SND_RESOURCE && module != 0 {
        return false;
    }
    // A name that is not a file, an image or a resource needs the system
    // sound table, which this service does not have.
    if flags & SND_FILENAME == 0 && flags & SND_MEMORY == 0 && flags & SND_RESOURCE != SND_RESOURCE
    {
        return false;
    }
    // Looping needs an asynchronous request, as documented.
    if flags & SND_LOOP != 0 && flags & SND_ASYNC == 0 {
        return false;
    }
    if flags & SND_NOSTOP != 0 && winmm.is_playing() {
        return false;
    }
    let bytes = if flags & SND_RESOURCE == SND_RESOURCE {
        // The resource is the `WAVE` type of the module's admitted image; a
        // missing resource is the documented failed call.
        match services.wave_resource(module, sound, wide, memory) {
            Some(bytes) => bytes,
            None => return false,
        }
    } else {
        match load(services, memory, sound, flags, wide) {
            Ok(bytes) => bytes,
            // Without SND_NODEFAULT Windows would play its default sound. This
            // device has none, so the call reports the failure either way.
            Err(_) => return false,
        }
    };
    let pcm = match super::wav::decode(&bytes) {
        Ok(pcm) => pcm,
        Err(_) => return false,
    };
    if pcm.is_empty() {
        return true;
    }
    if flags & SND_LOOP != 0 {
        // A looping device plays the sound again each time it ends; the queue
        // holds as many copies as fit in the ten seconds it stores.
        if !winmm.enqueue(&pcm) {
            return false;
        }
        while winmm.enqueue(&pcm) {}
        return true;
    }
    winmm.enqueue(&pcm)
}

/// `sndPlaySoundA/W`: `PlaySound` for a file or an image, asynchronous by
/// default and never falling back to a default sound.
pub(crate) fn snd_play_sound(
    winmm: &mut Winmm,
    services: &ServicesState,
    memory: &GuestMemory,
    sound: u64,
    flags: u32,
    wide: bool,
) -> bool {
    let mut flags = flags | SND_NODEFAULT;
    if flags & (SND_ASYNC | SND_MEMORY | SND_PURGE) == 0 {
        flags |= SND_ASYNC | SND_FILENAME;
    }
    play_sound(winmm, services, memory, sound, 0, flags, wide)
}
