// SPDX-License-Identifier: GPL-3.0-or-later

//! Mixer (`mmeapi.h`).
//!
//! One mixer device with one destination line, `Speakers`, and one source
//! line connected to it, `Wave out`. Each line carries two controls: a volume
//! fader with the documented `0..=65535` range, and a mute switch. The volume
//! and mute state scales the frames this service renders into the device queue,
//! so a guest that changes them hears the change in what the host drains.
//!
//! The structures are those of `mmeapi.h` for Win64. The wide forms hold
//! UTF-16 names: `MIXERCAPS` 80 bytes, `MIXERLINE` 288 and `MIXERCONTROL`
//! 228. The narrow forms hold the same fields with 8-bit names: 48, 176 and
//! 148 bytes. `MIXERLINECONTROLS` and `MIXERCONTROLDETAILS` are 32 bytes in
//! both forms, because their pointers are 8 bytes wide on this platform.

use super::{
    MAPPER, MIXERR_INVALCONTROL, MIXERR_INVALLINE, MIXERR_INVALVALUE, MMSYSERR_BADDEVICEID,
    MMSYSERR_INVALHANDLE, MMSYSERR_INVALPARAM, MMSYSERR_NOERROR, MMSYSERR_NOTSUPPORTED, Winmm,
    clear, write_ascii, write_wide,
};
use crate::memory::{GuestMemory, MemoryError};

const MIXERCAPS_W_SIZE: u32 = 80;
const MIXERCAPS_A_SIZE: u32 = 48;
const MIXERLINECONTROLS_SIZE: u32 = 32;
const MIXERCONTROLDETAILS_SIZE: u32 = 32;

/// Offsets of a `MIXERLINE` that depend on the width of its names.
#[derive(Clone, Copy)]
struct LineLayout {
    size: u32,
    long_name: u64,
    target: u64,
    target_name: u64,
}

const LINE_WIDE: LineLayout = LineLayout {
    size: 288,
    long_name: 80,
    target: 208,
    target_name: 224,
};

const LINE_NARROW: LineLayout = LineLayout {
    size: 176,
    long_name: 64,
    target: 128,
    target_name: 144,
};

/// Offsets of a `MIXERCONTROL` that depend on the width of its names.
#[derive(Clone, Copy)]
struct ControlLayout {
    size: u32,
    long_name: u64,
    minimum: u64,
    maximum: u64,
    long_minimum: u64,
    long_maximum: u64,
}

const CONTROL_WIDE: ControlLayout = ControlLayout {
    size: 228,
    long_name: 52,
    minimum: 180,
    maximum: 184,
    long_minimum: 188,
    long_maximum: 192,
};

const CONTROL_NARROW: ControlLayout = ControlLayout {
    size: 148,
    long_name: 36,
    minimum: 100,
    maximum: 104,
    long_minimum: 108,
    long_maximum: 112,
};
const MAXPNAMELEN: usize = 32;
const MIXER_SHORT_NAME_CHARS: usize = 16;
const MIXER_LONG_NAME_CHARS: usize = 64;

const MIXER_GETLINEINFOF_SOURCE: u32 = 0x1;
const MIXER_GETLINEINFOF_LINEID: u32 = 0x2;
const MIXER_GETLINEINFOF_COMPONENTTYPE: u32 = 0x3;
const MIXER_GETLINEINFOF_TARGETTYPE: u32 = 0x4;
const MIXER_GETLINEINFOF_QUERYMASK: u32 = 0xF;

const MIXER_GETLINECONTROLSF_ONEBYID: u32 = 0x1;
const MIXER_GETLINECONTROLSF_ONEBYTYPE: u32 = 0x2;
const MIXER_GETLINECONTROLSF_QUERYMASK: u32 = 0xF;
const MIXER_GETCONTROLDETAILSF_LISTTEXT: u32 = 0x1;
const MIXER_GETCONTROLDETAILSF_QUERYMASK: u32 = 0xF;
const MIXER_SETCONTROLDETAILSF_CUSTOM: u32 = 0x1;
const MIXER_SETCONTROLDETAILSF_QUERYMASK: u32 = 0xF;

const MIXERLINE_LINEF_ACTIVE: u32 = 0x1;
const MIXERLINE_LINEF_SOURCE: u32 = 0x8000_0000;
const MIXERLINE_COMPONENTTYPE_DST_SPEAKERS: u32 = 4;
const MIXERLINE_COMPONENTTYPE_SRC_WAVEOUT: u32 = 0x1008;
const MIXERLINE_TARGETTYPE_WAVEOUT: u32 = 1;

/// `MIXERCONTROL_CONTROLTYPE_VOLUME`: a fader in unsigned units.
const CONTROLTYPE_VOLUME: u32 = 0x5003_0001;
/// `MIXERCONTROL_CONTROLTYPE_MUTE`: a boolean switch.
const CONTROLTYPE_MUTE: u32 = 0x2001_0002;
const VOLUME_CONTROL: u32 = 1;
const MUTE_CONTROL: u32 = 2;
const DESTINATION_LINE: u32 = 0x0000_0001;
const SOURCE_LINE: u32 = 0x0001_0001;
const DEVICE_NAME: &str = "Xenora mixer";

/// A control the mixer offers.
#[derive(Clone, Copy)]
pub(crate) struct MixerControl {
    pub id: u32,
    pub kind: u32,
    pub short: &'static str,
    pub name: &'static str,
    pub minimum: u32,
    pub maximum: u32,
}

/// The two controls of every line.
pub(crate) const CONTROLS: [MixerControl; 2] = [
    MixerControl {
        id: VOLUME_CONTROL,
        kind: CONTROLTYPE_VOLUME,
        short: "Volume",
        name: "Wave volume",
        minimum: 0,
        maximum: 0xFFFF,
    },
    MixerControl {
        id: MUTE_CONTROL,
        kind: CONTROLTYPE_MUTE,
        short: "Mute",
        name: "Wave mute",
        minimum: 0,
        maximum: 1,
    },
];

/// A guest `MIXERCONTROLDETAILS`.
#[derive(Clone, Copy)]
pub(crate) struct MixerDetails {
    pub control: u32,
    pub channels: u32,
    pub detail_bytes: u32,
    pub values: u64,
}

impl MixerDetails {
    fn read(memory: &GuestMemory, address: u64) -> Result<Self, u32> {
        if address == 0 {
            return Err(MMSYSERR_INVALPARAM);
        }
        let size = memory.read_u32(address).map_err(fault)?;
        if size != MIXERCONTROLDETAILS_SIZE {
            return Err(MMSYSERR_INVALPARAM);
        }
        Ok(Self {
            control: memory.read_u32(address + 4).map_err(fault)?,
            channels: memory.read_u32(address + 8).map_err(fault)?,
            detail_bytes: memory.read_u32(address + 16).map_err(fault)?,
            values: memory.read_u64(address + 24).map_err(fault)?,
        })
    }

    fn control_of(&self) -> Result<MixerControl, u32> {
        CONTROLS
            .iter()
            .find(|control| control.id == self.control)
            .copied()
            .ok_or(MIXERR_INVALCONTROL)
    }
}

fn fault(error: MemoryError) -> u32 {
    let _ = error;
    MMSYSERR_INVALPARAM
}

/// `mixerGetNumDevs`.
pub(crate) fn mixer_get_num_devs() -> u32 {
    super::DEVICE_COUNT
}

/// `mixerOpen`.
pub(crate) fn mixer_open(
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
    if flags != 0 {
        return MMSYSERR_NOTSUPPORTED;
    }
    if callback != 0 {
        return MMSYSERR_NOTSUPPORTED;
    }
    if handle_out == 0 {
        return MMSYSERR_INVALPARAM;
    }
    let handle = winmm.add_mixer();
    match memory.write_u64(handle_out, handle) {
        Ok(()) => MMSYSERR_NOERROR,
        Err(error) => fault(error),
    }
}

/// `mixerClose`.
pub(crate) fn mixer_close(winmm: &mut Winmm, handle: u64) -> u32 {
    let index = match usize::try_from(handle.wrapping_sub(1)) {
        Ok(index) => index,
        Err(_) => return MMSYSERR_INVALHANDLE,
    };
    match winmm.mixers.get_mut(index) {
        Some(slot @ Some(())) => {
            *slot = None;
            MMSYSERR_NOERROR
        }
        _ => MMSYSERR_INVALHANDLE,
    }
}

/// `mixerGetDevCapsA/W`. The device identifier may be the mapper or an open
/// handle, as the documented function accepts either form.
pub(crate) fn mixer_get_dev_caps(
    winmm: &Winmm,
    memory: &mut GuestMemory,
    device: u64,
    caps: u64,
    size: u32,
    wide: bool,
) -> u32 {
    let known = device == 0 || device == MAPPER || winmm.check_mixer(device).is_ok();
    if !known {
        return MMSYSERR_BADDEVICEID;
    }
    let required = if wide {
        MIXERCAPS_W_SIZE
    } else {
        MIXERCAPS_A_SIZE
    };
    if caps == 0 || size < required {
        return MMSYSERR_INVALPARAM;
    }
    if let Err(error) = clear(memory, caps, required as usize) {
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
    // fdwSupport stays zero: no audio line support is claimed beyond the
    // documented default. cDestinations is the one speaker line.
    let support = caps + 8 + if wide { 64 } else { 32 };
    if let Err(error) = memory.write_u32(support, 0) {
        return fault(error);
    }
    if let Err(error) = memory.write_u32(support + 4, 1) {
        return fault(error);
    }
    MMSYSERR_NOERROR
}

/// `mixerGetLineInfoA/W`.
pub(crate) fn mixer_get_line_info(
    winmm: &mut Winmm,
    memory: &mut GuestMemory,
    handle: u64,
    line: u64,
    flags: u32,
    wide: bool,
) -> u32 {
    if let Err(code) = winmm.check_mixer(handle) {
        return code;
    }
    if line == 0 {
        return MMSYSERR_INVALPARAM;
    }
    let layout = if wide { LINE_WIDE } else { LINE_NARROW };
    let size = match memory.read_u32(line) {
        Ok(size) => size,
        Err(error) => return fault(error),
    };
    if size != layout.size {
        return MMSYSERR_INVALPARAM;
    }
    let query = flags & MIXER_GETLINEINFOF_QUERYMASK;
    let source = match query {
        0 => false,
        MIXER_GETLINEINFOF_SOURCE => {
            let destination = match memory.read_u32(line + 4) {
                Ok(value) => value,
                Err(error) => return fault(error),
            };
            let index = match memory.read_u32(line + 8) {
                Ok(value) => value,
                Err(error) => return fault(error),
            };
            if destination != 0 || index != 0 {
                return MIXERR_INVALLINE;
            }
            true
        }
        MIXER_GETLINEINFOF_LINEID => match memory.read_u32(line + 12) {
            Ok(DESTINATION_LINE) => false,
            Ok(SOURCE_LINE) => true,
            Ok(_) => return MIXERR_INVALLINE,
            Err(error) => return fault(error),
        },
        MIXER_GETLINEINFOF_COMPONENTTYPE => match memory.read_u32(line + 32) {
            Ok(MIXERLINE_COMPONENTTYPE_DST_SPEAKERS) => false,
            Ok(MIXERLINE_COMPONENTTYPE_SRC_WAVEOUT) => true,
            Ok(_) => return MIXERR_INVALLINE,
            Err(error) => return fault(error),
        },
        MIXER_GETLINEINFOF_TARGETTYPE => match memory.read_u32(line + layout.target) {
            Ok(MIXERLINE_TARGETTYPE_WAVEOUT) => true,
            Ok(_) => return MIXERR_INVALLINE,
            Err(error) => return fault(error),
        },
        _ => return MMSYSERR_INVALPARAM,
    };
    if let Err(error) = clear(memory, line, layout.size as usize) {
        return fault(error);
    }
    let write = |memory: &mut GuestMemory, offset: u64, value: u32| {
        memory.write_u32(line + offset, value).map_err(fault)
    };
    let outcome = (|| -> Result<(), u32> {
        write(memory, 0, layout.size)?;
        write(memory, 8, u32::from(source))?;
        write(
            memory,
            12,
            if source {
                SOURCE_LINE
            } else {
                DESTINATION_LINE
            },
        )?;
        write(
            memory,
            16,
            MIXERLINE_LINEF_ACTIVE | if source { MIXERLINE_LINEF_SOURCE } else { 0 },
        )?;
        write(
            memory,
            32,
            if source {
                MIXERLINE_COMPONENTTYPE_SRC_WAVEOUT
            } else {
                MIXERLINE_COMPONENTTYPE_DST_SPEAKERS
            },
        )?;
        write(memory, 36, 2)?;
        write(memory, 40, u32::from(source))?;
        write(memory, 44, CONTROLS.len() as u32)?;
        Ok(())
    })();
    if let Err(code) = outcome {
        return code;
    }
    let (short, long) = if source {
        ("Wave out", "Wave out source")
    } else {
        ("Speakers", "Speakers destination")
    };
    let names = if wide {
        write_wide(memory, line + 48, MIXER_SHORT_NAME_CHARS, short)
            .and_then(|()| write_wide(memory, line + layout.long_name, MIXER_LONG_NAME_CHARS, long))
    } else {
        write_ascii(memory, line + 48, MIXER_SHORT_NAME_CHARS, short).and_then(|()| {
            write_ascii(memory, line + layout.long_name, MIXER_LONG_NAME_CHARS, long)
        })
    };
    if let Err(error) = names {
        return fault(error);
    }
    // The target of the source line is the wave-out device, as the documented
    // structure describes: type, device identifier and product name.
    let outcome = (|| -> Result<(), u32> {
        write(
            memory,
            layout.target,
            if source {
                MIXERLINE_TARGETTYPE_WAVEOUT
            } else {
                0
            },
        )?;
        write(memory, layout.target + 4, 0)?;
        write(memory, layout.target + 8, 0)?;
        write(memory, layout.target + 10, 0)?;
        write(memory, layout.target + 12, 0x0001_0000)?;
        Ok(())
    })();
    if let Err(code) = outcome {
        return code;
    }
    let name = if wide {
        write_wide(memory, line + layout.target_name, MAXPNAMELEN, DEVICE_NAME)
    } else {
        write_ascii(memory, line + layout.target_name, MAXPNAMELEN, DEVICE_NAME)
    };
    if let Err(error) = name {
        return fault(error);
    }
    MMSYSERR_NOERROR
}

/// Write one `MIXERCONTROL` at `address`.
fn write_control(
    memory: &mut GuestMemory,
    address: u64,
    control: MixerControl,
    wide: bool,
) -> Result<(), u32> {
    let layout = if wide { CONTROL_WIDE } else { CONTROL_NARROW };
    clear(memory, address, layout.size as usize).map_err(fault)?;
    let write = |memory: &mut GuestMemory, offset: u64, value: u32| {
        memory.write_u32(address + offset, value).map_err(fault)
    };
    write(memory, 0, layout.size)?;
    write(memory, 4, control.id)?;
    write(memory, 8, control.kind)?;
    // A uniform control is the same on every channel of the line.
    write(memory, 12, 0x1)?;
    write(memory, 16, 0)?;
    let names = if wide {
        write_wide(memory, address + 20, MIXER_SHORT_NAME_CHARS, control.short).and_then(|()| {
            write_wide(
                memory,
                address + layout.long_name,
                MIXER_LONG_NAME_CHARS,
                control.name,
            )
        })
    } else {
        write_ascii(memory, address + 20, MIXER_SHORT_NAME_CHARS, control.short).and_then(|()| {
            write_ascii(
                memory,
                address + layout.long_name,
                MIXER_LONG_NAME_CHARS,
                control.name,
            )
        })
    };
    names.map_err(fault)?;
    write(memory, layout.minimum, control.minimum)?;
    write(memory, layout.maximum, control.maximum)?;
    write(memory, layout.long_minimum, control.minimum)?;
    write(memory, layout.long_maximum, control.maximum)?;
    Ok(())
}

/// `mixerGetLineControlsA/W`.
pub(crate) fn mixer_get_line_controls(
    winmm: &mut Winmm,
    memory: &mut GuestMemory,
    handle: u64,
    controls: u64,
    flags: u32,
    wide: bool,
) -> u32 {
    if let Err(code) = winmm.check_mixer(handle) {
        return code;
    }
    if controls == 0 {
        return MMSYSERR_INVALPARAM;
    }
    let read =
        |memory: &GuestMemory, offset: u64| memory.read_u32(controls + offset).map_err(fault);
    let size = match read(memory, 0) {
        Ok(size) => size,
        Err(code) => return code,
    };
    let line = match read(memory, 4) {
        Ok(line) => line,
        Err(code) => return code,
    };
    let selector = match read(memory, 8) {
        Ok(selector) => selector,
        Err(code) => return code,
    };
    let requested = match read(memory, 12) {
        Ok(requested) => requested,
        Err(code) => return code,
    };
    let control_bytes = match read(memory, 16) {
        Ok(bytes) => bytes,
        Err(code) => return code,
    };
    let target = match memory.read_u64(controls + 24) {
        Ok(target) => target,
        Err(error) => return fault(error),
    };
    if size != MIXERLINECONTROLS_SIZE {
        return MMSYSERR_INVALPARAM;
    }
    if line != DESTINATION_LINE && line != SOURCE_LINE {
        return MIXERR_INVALLINE;
    }
    let query = flags & MIXER_GETLINECONTROLSF_QUERYMASK;
    let wanted: Vec<MixerControl> = match query {
        0 => CONTROLS.to_vec(),
        MIXER_GETLINECONTROLSF_ONEBYID => CONTROLS
            .iter()
            .filter(|control| control.id == selector)
            .copied()
            .collect(),
        MIXER_GETLINECONTROLSF_ONEBYTYPE => CONTROLS
            .iter()
            .filter(|control| control.kind == selector)
            .copied()
            .collect(),
        _ => return MMSYSERR_INVALPARAM,
    };
    if wanted.is_empty() {
        return MIXERR_INVALCONTROL;
    }
    // A zero count asks for the number of controls only, as documented.
    if requested == 0 || target == 0 {
        if let Err(error) = memory.write_u32(controls + 12, wanted.len() as u32) {
            return fault(error);
        }
        return MMSYSERR_NOERROR;
    }
    let layout = if wide { CONTROL_WIDE } else { CONTROL_NARROW };
    if control_bytes != layout.size {
        return MMSYSERR_INVALPARAM;
    }
    if (requested as usize) < wanted.len() {
        return MMSYSERR_INVALPARAM;
    }
    for (index, control) in wanted.iter().enumerate() {
        let at = target + index as u64 * u64::from(layout.size);
        if let Err(code) = write_control(memory, at, *control, wide) {
            return code;
        }
    }
    if let Err(error) = memory.write_u32(controls + 12, wanted.len() as u32) {
        return fault(error);
    }
    MMSYSERR_NOERROR
}

/// `mixerGetControlDetailsA/W`.
pub(crate) fn mixer_get_control_details(
    winmm: &mut Winmm,
    memory: &mut GuestMemory,
    handle: u64,
    details: u64,
    flags: u32,
) -> u32 {
    if let Err(code) = winmm.check_mixer(handle) {
        return code;
    }
    if flags & MIXER_GETCONTROLDETAILSF_QUERYMASK == MIXER_GETCONTROLDETAILSF_LISTTEXT {
        return MMSYSERR_NOTSUPPORTED;
    }
    let details = match MixerDetails::read(memory, details) {
        Ok(details) => details,
        Err(code) => return code,
    };
    let control = match details.control_of() {
        Ok(control) => control,
        Err(code) => return code,
    };
    if details.values == 0 {
        return MMSYSERR_INVALPARAM;
    }
    if details.detail_bytes != 4 {
        return MIXERR_INVALVALUE;
    }
    let channels = if control.id == VOLUME_CONTROL {
        details.channels
    } else {
        1
    };
    if channels == 1 {
        let value = if control.id == VOLUME_CONTROL {
            u32::from(winmm.left)
        } else {
            u32::from(winmm.mute)
        };
        match memory.write_u32(details.values, value) {
            Ok(()) => MMSYSERR_NOERROR,
            Err(error) => fault(error),
        }
    } else if channels == 2 {
        let outcome = memory
            .write_u32(details.values, u32::from(winmm.left))
            .and_then(|()| memory.write_u32(details.values + 4, u32::from(winmm.right)));
        match outcome {
            Ok(()) => MMSYSERR_NOERROR,
            Err(error) => fault(error),
        }
    } else {
        MIXERR_INVALVALUE
    }
}

/// `mixerSetControlDetails`.
pub(crate) fn mixer_set_control_details(
    winmm: &mut Winmm,
    memory: &mut GuestMemory,
    handle: u64,
    details: u64,
    flags: u32,
) -> u32 {
    if let Err(code) = winmm.check_mixer(handle) {
        return code;
    }
    if flags & MIXER_SETCONTROLDETAILSF_QUERYMASK == MIXER_SETCONTROLDETAILSF_CUSTOM {
        return MMSYSERR_NOTSUPPORTED;
    }
    let details = match MixerDetails::read(memory, details) {
        Ok(details) => details,
        Err(code) => return code,
    };
    let control = match details.control_of() {
        Ok(control) => control,
        Err(code) => return code,
    };
    if details.values == 0 {
        return MMSYSERR_INVALPARAM;
    }
    if details.detail_bytes != 4 {
        return MIXERR_INVALVALUE;
    }
    match control.id {
        VOLUME_CONTROL => {
            let values = if details.channels == 2 {
                let left = match memory.read_u32(details.values) {
                    Ok(value) => value,
                    Err(error) => return fault(error),
                };
                let right = match memory.read_u32(details.values + 4) {
                    Ok(value) => value,
                    Err(error) => return fault(error),
                };
                (left, right)
            } else if details.channels == 1 {
                let value = match memory.read_u32(details.values) {
                    Ok(value) => value,
                    Err(error) => return fault(error),
                };
                (value, value)
            } else {
                return MIXERR_INVALVALUE;
            };
            if values.0 > u32::from(u16::MAX) || values.1 > u32::from(u16::MAX) {
                return MIXERR_INVALVALUE;
            }
            winmm.left = values.0 as u16;
            winmm.right = values.1 as u16;
            MMSYSERR_NOERROR
        }
        MUTE_CONTROL => {
            let value = match memory.read_u32(details.values) {
                Ok(value) => value,
                Err(error) => return fault(error),
            };
            if value > 1 {
                return MIXERR_INVALVALUE;
            }
            winmm.mute = value == 1;
            MMSYSERR_NOERROR
        }
        _ => MIXERR_INVALCONTROL,
    }
}
