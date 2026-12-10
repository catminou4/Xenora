// SPDX-License-Identifier: GPL-3.0-or-later

//! Media Control Interface, command-string form.
//!
//! The grammar is the documented verb, device and arguments form. This service
//! implements the commands a program needs to open a file, play it, ask where
//! it stands and close it, for the two device types whose media it can decode:
//! `waveaudio` through the codecs of `xenora-audio-codecs`, and `sequencer`
//! through the tempo map of a Standard MIDI File. A reply that the device does
//! not have - a title, a track count - is refused with the documented code
//! rather than invented.
//!
//! The device renders into the same 48 kHz stereo queue as `PlaySound`, so a
//! played wave file is heard once and `position` reports the end of the sound:
//! this offline device has no clock that advances while the guest does nothing.

use xenora_audio_codecs::midi::parse as parse_smf;

use super::{DEVICE_CHANNELS, DEVICE_RATE, MciDevice, MciKind, Winmm, write_ascii, write_wide};
use crate::memory::{GuestMemory, MemoryError};
use crate::services::ServicesState;

/// `MCIERR_BASE` from `mciapi.h`.
const MCIERR_BASE: u32 = 256;
pub(crate) const MCIERR_INVALID_DEVICE_ID: u32 = MCIERR_BASE + 1;
const MCIERR_UNRECOGNIZED_KEYWORD: u32 = MCIERR_BASE + 3;
const MCIERR_UNRECOGNIZED_COMMAND: u32 = MCIERR_BASE + 5;
const MCIERR_MISSING_COMMAND_STRING: u32 = MCIERR_BASE + 11;
const MCIERR_PARAM_OVERFLOW: u32 = MCIERR_BASE + 12;
const MCIERR_BAD_INTEGER: u32 = MCIERR_BASE + 14;
const MCIERR_UNSUPPORTED_FUNCTION: u32 = MCIERR_BASE + 18;
const MCIERR_FILE_NOT_FOUND: u32 = MCIERR_BASE + 19;
const MCIERR_DEVICE_NOT_READY: u32 = MCIERR_BASE + 20;
const MCIERR_DEVICE_TYPE_REQUIRED: u32 = MCIERR_BASE + 31;
const MCIERR_DUPLICATE_ALIAS: u32 = MCIERR_BASE + 33;
const MCIERR_MISSING_DEVICE_NAME: u32 = MCIERR_BASE + 36;
const MCIERR_BAD_TIME_FORMAT: u32 = MCIERR_BASE + 37;
const MCIERR_NO_CLOSING_QUOTE: u32 = MCIERR_BASE + 38;
const MCIERR_INVALID_FILE: u32 = MCIERR_BASE + 40;

/// `MCI_MODE_*` from `mciapi.h`, on the `MCI_STRING_OFFSET` base of 512.
const MCI_MODE_STOP: u32 = 525;
const MCI_MODE_PLAY: u32 = 526;
const MCI_MODE_PAUSE: u32 = 529;
const MCI_MODE_OPEN: u32 = 530;

/// The identifier `mciGetDeviceID` answers for a name that is not open.
pub(crate) const MCIDEVICEID_NONE: u32 = 0;

/// The longest command string read from the guest.
const MAX_COMMAND: usize = 2048;
/// The longest narrow string read from the guest.
const MAX_NAME: usize = 512;
/// Frames in one millisecond at the device rate.
const FRAMES_PER_MS: usize = (DEVICE_RATE / 1000) as usize;

fn fault(error: MemoryError) -> u32 {
    let _ = error;
    MCIERR_PARAM_OVERFLOW
}

/// Split a command string into words, keeping a quoted argument as one word.
fn tokenize(command: &str) -> Result<Vec<String>, u32> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut started = false;
    for character in command.chars() {
        if character == '"' {
            quoted = !quoted;
            started = true;
            continue;
        }
        if character.is_whitespace() && !quoted {
            if started && !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            started = false;
            continue;
        }
        started = true;
        current.push(character);
    }
    if quoted {
        return Err(MCIERR_NO_CLOSING_QUOTE);
    }
    if !current.is_empty() {
        words.push(current);
    }
    if words.is_empty() {
        return Err(MCIERR_MISSING_COMMAND_STRING);
    }
    Ok(words)
}

fn number(word: &str) -> Result<u64, u32> {
    word.parse::<u64>().map_err(|_| MCIERR_BAD_INTEGER)
}

/// The device behind a name, or the documented invalid-identifier code.
fn device_id(winmm: &Winmm, name: &str) -> Result<u32, u32> {
    winmm
        .devices
        .iter()
        .find(|(_, device)| device.alias.eq_ignore_ascii_case(name))
        .map(|(id, _)| *id)
        .ok_or(MCIERR_INVALID_DEVICE_ID)
}

fn extension(name: &str) -> String {
    let dot = name.rfind('.').map(|index| index + 1).unwrap_or(name.len());
    name[dot..].to_ascii_lowercase()
}

fn open(
    winmm: &mut Winmm,
    services: &ServicesState,
    words: &[String],
) -> Result<Option<String>, u32> {
    let element = words.get(1).ok_or(MCIERR_MISSING_DEVICE_NAME)?.clone();
    let mut kind_name: Option<String> = None;
    let mut alias: Option<String> = None;
    let mut at = 2usize;
    while at < words.len() {
        match words[at].to_ascii_lowercase().as_str() {
            "type" => {
                kind_name = Some(
                    words
                        .get(at + 1)
                        .ok_or(MCIERR_UNRECOGNIZED_KEYWORD)?
                        .to_ascii_lowercase(),
                );
                at += 2;
            }
            "alias" => {
                alias = Some(
                    words
                        .get(at + 1)
                        .ok_or(MCIERR_UNRECOGNIZED_KEYWORD)?
                        .clone(),
                );
                at += 2;
            }
            "shareable" | "shared" => at += 1,
            _ => return Err(MCIERR_UNRECOGNIZED_KEYWORD),
        }
    }
    if let Some(name) = &alias
        && winmm
            .devices
            .values()
            .any(|device| device.alias.eq_ignore_ascii_case(name))
    {
        return Err(MCIERR_DUPLICATE_ALIAS);
    }
    let kind_name = match kind_name {
        Some(name) => name,
        None => match extension(&element).as_str() {
            "wav" => "waveaudio".to_owned(),
            "mid" | "midi" | "rmi" => "sequencer".to_owned(),
            _ => return Err(MCIERR_DEVICE_TYPE_REQUIRED),
        },
    };
    if element.eq_ignore_ascii_case("new") {
        return Err(MCIERR_UNSUPPORTED_FUNCTION);
    }
    let bytes = services
        .file_contents(&element)
        .ok_or(MCIERR_FILE_NOT_FOUND)?;
    let kind = match kind_name.as_str() {
        "waveaudio" => MciKind::Wave(super::wav::decode(&bytes).map_err(|_| MCIERR_INVALID_FILE)?),
        "sequencer" => {
            let smf = parse_smf(&bytes).map_err(|_| MCIERR_INVALID_FILE)?;
            let last = smf
                .tracks
                .iter()
                .filter_map(|track| track.last().map(|event| event.tick))
                .max()
                .unwrap_or(0);
            let tempo = smf.tempo_map();
            let length_ms = if smf.format == 2 {
                // A format 2 file holds independent sequences: the longest one
                // sets the length of the device.
                smf.tracks
                    .iter()
                    .map(|track| {
                        let end = track.last().map(|event| event.tick).unwrap_or(0);
                        xenora_audio_codecs::midi::samples_at(smf.division, &tempo, end, 1_000)
                    })
                    .max()
                    .unwrap_or(0)
            } else {
                xenora_audio_codecs::midi::samples_at(smf.division, &tempo, last, 1_000)
            };
            MciKind::Sequence { length_ms }
        }
        _ => return Err(MCIERR_DEVICE_TYPE_REQUIRED),
    };
    let id = winmm.next_device;
    winmm.next_device += 1;
    let reply = match &alias {
        Some(_) => None,
        None => Some(id.to_string()),
    };
    winmm.devices.insert(
        id,
        MciDevice {
            alias: alias.unwrap_or_default(),
            element,
            kind,
            mode: MCI_MODE_OPEN,
            position_ms: 0,
        },
    );
    Ok(reply)
}

fn close(winmm: &mut Winmm, words: &[String]) -> Result<Option<String>, u32> {
    match words.get(1) {
        Some(name) => {
            let id = device_id(winmm, name)?;
            winmm.devices.remove(&id);
            Ok(None)
        }
        None => {
            winmm.devices.clear();
            Ok(None)
        }
    }
}

fn play(winmm: &mut Winmm, words: &[String]) -> Result<Option<String>, u32> {
    let name = words.get(1).ok_or(MCIERR_MISSING_DEVICE_NAME)?;
    let id = device_id(winmm, name)?;
    let mut from: u64 = 0;
    let mut to: Option<u64> = None;
    let mut at = 2usize;
    while at < words.len() {
        match words[at].to_ascii_lowercase().as_str() {
            "from" => {
                from = number(words.get(at + 1).ok_or(MCIERR_BAD_INTEGER)?)?;
                at += 2;
            }
            "to" => {
                to = Some(number(words.get(at + 1).ok_or(MCIERR_BAD_INTEGER)?)?);
                at += 2;
            }
            "notify" | "wait" => at += 1,
            _ => return Err(MCIERR_UNRECOGNIZED_KEYWORD),
        }
    }
    let device = winmm.devices.get_mut(&id).ok_or(MCIERR_INVALID_DEVICE_ID)?;
    let length = device.kind.length_ms();
    let start = from.min(length);
    let end = to.unwrap_or(length).min(length).max(start);
    let pcm = match &mut device.kind {
        MciKind::Wave(pcm) => std::mem::take(pcm),
        MciKind::Sequence { .. } => Vec::new(),
    };
    device.mode = MCI_MODE_PLAY;
    device.position_ms = end;
    // Without a `to` argument the device plays to the end of the decoded
    // buffer. The millisecond length of `status length` rounds down, so it
    // must not shorten the sound.
    let frames = pcm.len() / DEVICE_CHANNELS;
    let start_frame = (start as usize * FRAMES_PER_MS).min(frames);
    let end_frame = match to {
        Some(to) => (to as usize * FRAMES_PER_MS).min(frames).max(start_frame),
        None => frames,
    };
    let slice = pcm[start_frame * 2..end_frame * 2].to_vec();
    let played = winmm.enqueue(&slice);
    if let Some(device) = winmm.devices.get_mut(&id)
        && let MciKind::Wave(stored) = &mut device.kind
    {
        *stored = pcm;
    }
    if !played {
        return Err(MCIERR_DEVICE_NOT_READY);
    }
    Ok(None)
}

fn set_mode(winmm: &mut Winmm, words: &[String], mode: u32) -> Result<Option<String>, u32> {
    let name = words.get(1).ok_or(MCIERR_MISSING_DEVICE_NAME)?;
    let id = device_id(winmm, name)?;
    if let Some(device) = winmm.devices.get_mut(&id) {
        device.mode = mode;
    }
    if mode == MCI_MODE_STOP {
        winmm.purge();
    }
    Ok(None)
}

fn seek(winmm: &mut Winmm, words: &[String]) -> Result<Option<String>, u32> {
    let name = words.get(1).ok_or(MCIERR_MISSING_DEVICE_NAME)?;
    let id = device_id(winmm, name)?;
    let device = winmm.devices.get_mut(&id).ok_or(MCIERR_INVALID_DEVICE_ID)?;
    let length = device.kind.length_ms();
    let target = match words
        .get(2)
        .map(|word| word.to_ascii_lowercase())
        .as_deref()
    {
        Some("to") => number(words.get(3).ok_or(MCIERR_BAD_INTEGER)?)?,
        Some("start") => 0,
        Some("end") => length,
        _ => return Err(MCIERR_UNRECOGNIZED_KEYWORD),
    };
    device.position_ms = target.min(length);
    Ok(None)
}

fn set(winmm: &mut Winmm, words: &[String]) -> Result<Option<String>, u32> {
    let name = words.get(1).ok_or(MCIERR_MISSING_DEVICE_NAME)?;
    device_id(winmm, name)?;
    if words.len() == 5
        && words[2].eq_ignore_ascii_case("time")
        && words[3].eq_ignore_ascii_case("format")
        && matches!(
            words[4].to_ascii_lowercase().as_str(),
            "milliseconds" | "ms" | "msec"
        )
    {
        return Ok(None);
    }
    if words
        .get(2)
        .is_some_and(|word| word.eq_ignore_ascii_case("time"))
    {
        return Err(MCIERR_BAD_TIME_FORMAT);
    }
    Err(MCIERR_UNRECOGNIZED_KEYWORD)
}

fn status(winmm: &mut Winmm, words: &[String]) -> Result<Option<String>, u32> {
    let name = words.get(1).ok_or(MCIERR_MISSING_DEVICE_NAME)?;
    let id = device_id(winmm, name)?;
    let device = winmm.devices.get(&id).ok_or(MCIERR_INVALID_DEVICE_ID)?;
    let item = words
        .get(2)
        .ok_or(MCIERR_UNRECOGNIZED_KEYWORD)?
        .to_ascii_lowercase();
    let reply = match item.as_str() {
        "length" => device.kind.length_ms().to_string(),
        "position" => device.position_ms.to_string(),
        "mode" => device.mode.to_string(),
        "ready" | "media" => "true".to_owned(),
        "time" => "milliseconds".to_owned(),
        "number" => "1".to_owned(),
        _ => return Err(MCIERR_UNRECOGNIZED_KEYWORD),
    };
    Ok(Some(reply))
}

fn info(winmm: &mut Winmm, words: &[String]) -> Result<Option<String>, u32> {
    let name = words.get(1).ok_or(MCIERR_MISSING_DEVICE_NAME)?;
    let id = device_id(winmm, name)?;
    let device = winmm.devices.get(&id).ok_or(MCIERR_INVALID_DEVICE_ID)?;
    match words.get(2).map(|word| word.to_ascii_lowercase()) {
        Some(item) if item == "file" => Ok(Some(device.element.clone())),
        Some(item) if item == "product" => Ok(Some("Xenora audio device".to_owned())),
        _ => Err(MCIERR_UNRECOGNIZED_KEYWORD),
    }
}

/// Run one command string.
fn command(
    winmm: &mut Winmm,
    services: &ServicesState,
    words: &[String],
) -> Result<Option<String>, u32> {
    match words[0].to_ascii_lowercase().as_str() {
        "open" => open(winmm, services, words),
        "close" => close(winmm, words),
        "play" => play(winmm, words),
        "stop" => set_mode(winmm, words, MCI_MODE_STOP),
        "pause" => set_mode(winmm, words, MCI_MODE_PAUSE),
        "resume" => set_mode(winmm, words, MCI_MODE_PLAY),
        "seek" => seek(winmm, words),
        "set" => set(winmm, words),
        "status" => status(winmm, words),
        "info" => info(winmm, words),
        _ => Err(MCIERR_UNRECOGNIZED_COMMAND),
    }
}

fn write_reply(memory: &mut GuestMemory, buffer: u64, length: u32, reply: &str, wide: bool) -> u32 {
    if buffer == 0 || length == 0 {
        return 0;
    }
    let chars = length as usize;
    // The buffer must hold the text and its terminating null.
    let fits = if wide {
        reply.chars().count() < chars
    } else {
        reply.len() < chars
    };
    if !fits {
        return MCIERR_PARAM_OVERFLOW;
    }
    let outcome = if wide {
        write_wide(memory, buffer, chars, reply)
    } else {
        write_ascii(memory, buffer, chars, reply)
    };
    match outcome {
        Ok(()) => 0,
        Err(error) => fault(error),
    }
}

/// `mciSendStringA/W`.
pub(crate) fn mci_send_string(
    winmm: &mut Winmm,
    services: &ServicesState,
    memory: &mut GuestMemory,
    command_pointer: u64,
    buffer: u64,
    length: u32,
    wide: bool,
) -> u32 {
    if command_pointer == 0 {
        return MCIERR_MISSING_COMMAND_STRING;
    }
    let text = if wide {
        super::read_wide(memory, command_pointer, MAX_COMMAND)
    } else {
        super::read_ascii(memory, command_pointer, MAX_COMMAND)
    };
    let text = match text {
        Ok(text) => text,
        Err(_) => return MCIERR_MISSING_COMMAND_STRING,
    };
    let words = match tokenize(&text) {
        Ok(words) => words,
        Err(code) => return code,
    };
    match command(winmm, services, &words) {
        Ok(Some(reply)) => write_reply(memory, buffer, length, &reply, wide),
        Ok(None) => 0,
        Err(code) => code,
    }
}

/// `mciGetDeviceIDW/A`.
pub(crate) fn mci_get_device_id(winmm: &Winmm, memory: &GuestMemory, name: u64, wide: bool) -> u32 {
    let text = if wide {
        super::read_wide(memory, name, MAX_NAME)
    } else {
        super::read_ascii(memory, name, MAX_NAME)
    };
    match text {
        Ok(text) => device_id(winmm, &text).unwrap_or(MCIDEVICEID_NONE),
        Err(_) => MCIDEVICEID_NONE,
    }
}

/// The documentation text of an MCI error, in this project's words.
pub(crate) fn mci_error_text(code: u32) -> Option<&'static str> {
    Some(match code {
        MCIERR_INVALID_DEVICE_ID => "The device identifier is not valid or the device is closed.",
        MCIERR_UNRECOGNIZED_KEYWORD => "The device does not recognize a parameter of this command.",
        MCIERR_UNRECOGNIZED_COMMAND => "The device does not recognize this command.",
        MCIERR_MISSING_COMMAND_STRING => "No command string was given.",
        MCIERR_PARAM_OVERFLOW => "The reply does not fit in the buffer.",
        MCIERR_BAD_INTEGER => "This command does not accept this integer.",
        MCIERR_UNSUPPORTED_FUNCTION => "This device does not support the command.",
        MCIERR_FILE_NOT_FOUND => "The requested file was not found.",
        MCIERR_DEVICE_NOT_READY => "The device is not ready.",
        MCIERR_DEVICE_TYPE_REQUIRED => "The device type is required or not installed.",
        MCIERR_DUPLICATE_ALIAS => "This alias already names an open device.",
        MCIERR_MISSING_DEVICE_NAME => "No device name was given.",
        MCIERR_BAD_TIME_FORMAT => "This time format is not supported.",
        MCIERR_NO_CLOSING_QUOTE => "A closing quote is missing.",
        MCIERR_INVALID_FILE => "The file is not a media file this device reads.",
        _ => return None,
    })
}

/// `mciGetErrorStringA/W`.
pub(crate) fn mci_get_error_string(
    memory: &mut GuestMemory,
    code: u32,
    buffer: u64,
    length: u32,
    wide: bool,
) -> bool {
    let Some(text) = mci_error_text(code) else {
        return false;
    };
    write_reply(memory, buffer, length, text, wide) == 0
}
