// SPDX-License-Identifier: GPL-3.0-or-later

//! Reader for Standard MIDI Files, aligned to the Standard MIDI File 1.0
//! specification.
//!
//! The parser keeps every event in file order with its absolute tick, and
//! offers a merge of all tracks for format 0 and 1 files. Format 2 files are
//! returned with their independent sequences untouched. The header division is
//! either metrical (ticks per quarter note) or SMPTE (frames per second and
//! ticks per frame); SMPTE timing ignores the tempo map, and -29 frames per
//! second means the 30-frame drop-frame rate of 30000/1001.

use crate::CodecError;

const HEADER: &[u8; 4] = b"MThd";
const TRACK: &[u8; 4] = b"MTrk";

/// One MIDI event with its absolute position in ticks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// Absolute time in ticks from the start of the track.
    pub tick: u64,
    /// The event itself.
    pub kind: EventKind,
}

/// The events a Standard MIDI File can carry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    /// A note is released.
    NoteOff {
        /// MIDI channel, 0 to 15.
        channel: u8,
        /// Key number, 0 to 127.
        key: u8,
        /// Release velocity, 0 to 127.
        velocity: u8,
    },
    /// A note starts; a zero velocity is a release.
    NoteOn {
        /// MIDI channel, 0 to 15.
        channel: u8,
        /// Key number, 0 to 127.
        key: u8,
        /// Attack velocity, 0 to 127.
        velocity: u8,
    },
    /// Aftertouch for one key.
    PolyPressure {
        /// MIDI channel, 0 to 15.
        channel: u8,
        /// Key number, 0 to 127.
        key: u8,
        /// Pressure, 0 to 127.
        pressure: u8,
    },
    /// A controller changed.
    Control {
        /// MIDI channel, 0 to 15.
        channel: u8,
        /// Controller number, 0 to 127.
        controller: u8,
        /// New value, 0 to 127.
        value: u8,
    },
    /// A program, or instrument, was selected.
    Program {
        /// MIDI channel, 0 to 15.
        channel: u8,
        /// Program number, 0 to 127.
        program: u8,
    },
    /// Aftertouch for the whole channel.
    ChannelPressure {
        /// MIDI channel, 0 to 15.
        channel: u8,
        /// Pressure, 0 to 127.
        pressure: u8,
    },
    /// The pitch wheel moved.
    PitchBend {
        /// MIDI channel, 0 to 15.
        channel: u8,
        /// 14-bit value, centred on 8192.
        value: u16,
    },
    /// A system exclusive payload, without the leading status byte.
    SysEx(Vec<u8>),
    /// A meta event.
    Meta {
        /// The byte after `0xFF`.
        kind: u8,
        /// The payload.
        data: Vec<u8>,
    },
}

impl EventKind {
    /// The channel this event belongs to, when it has one.
    pub fn channel(&self) -> Option<u8> {
        match self {
            Self::NoteOff { channel, .. }
            | Self::NoteOn { channel, .. }
            | Self::PolyPressure { channel, .. }
            | Self::Control { channel, .. }
            | Self::Program { channel, .. }
            | Self::ChannelPressure { channel, .. }
            | Self::PitchBend { channel, .. } => Some(*channel),
            Self::SysEx(_) | Self::Meta { .. } => None,
        }
    }
}

/// One tempo setting of the tempo map, in microseconds per quarter note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TempoChange {
    /// Tick at which the tempo starts.
    pub tick: u64,
    /// Microseconds per quarter note; 500000 is 120 beats per minute.
    pub micros_per_quarter: u32,
}

/// The time division of a Standard MIDI File header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeDivision {
    /// Ticks per quarter note; the tempo map gives the length of a quarter.
    Metrical(u16),
    /// SMPTE frames per second and ticks per frame; the tempo map does not
    /// apply.
    Smpte {
        /// 24, 25, 29 (30-frame drop frame, 30000/1001) or 30.
        frames_per_second: u8,
        /// Ticks in one frame; never zero.
        ticks_per_frame: u8,
    },
}

/// A parsed Standard MIDI File.
#[derive(Clone, Debug)]
pub struct Smf {
    /// 0 for one merged track, 1 for simultaneous tracks, 2 for patterns.
    pub format: u16,
    /// The header time division.
    pub division: TimeDivision,
    /// One event list per track, each sorted by tick.
    pub tracks: Vec<Vec<Event>>,
}

fn be16(data: &[u8]) -> u16 {
    u16::from_be_bytes([data[0], data[1]])
}

fn be32(data: &[u8]) -> u32 {
    u32::from_be_bytes([data[0], data[1], data[2], data[3]])
}

/// Read a variable-length quantity of at most four bytes.
fn variable(data: &[u8], at: &mut usize) -> Result<u32, CodecError> {
    let mut value = 0u32;
    for _ in 0..4 {
        let byte = *data
            .get(*at)
            .ok_or(CodecError::Format("truncated variable-length value"))?;
        *at += 1;
        value = (value << 7) | u32::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(CodecError::Format(
        "variable-length value longer than four bytes",
    ))
}

/// Parse a Standard MIDI File.
pub fn parse(data: &[u8]) -> Result<Smf, CodecError> {
    if data.len() < 14 || &data[0..4] != HEADER {
        return Err(CodecError::Format("missing MThd header"));
    }
    let header_length =
        usize::try_from(be32(&data[4..8])).map_err(|_| CodecError::Format("header length"))?;
    if header_length < 6 || data.len() < 8 + header_length {
        return Err(CodecError::Format("short MThd header"));
    }
    let format = be16(&data[8..10]);
    let declared = be16(&data[10..12]);
    let raw_division = be16(&data[12..14]);
    if format > 2 {
        return Err(CodecError::Format("unknown file format"));
    }
    let division = if raw_division & 0x8000 != 0 {
        // The high byte is the negative SMPTE format; 0xE7 is -25.
        let frames_per_second = ((raw_division >> 8) as u8).wrapping_neg();
        let ticks_per_frame = (raw_division & 0xff) as u8;
        if !matches!(frames_per_second, 24 | 25 | 29 | 30) {
            return Err(CodecError::Format("unknown SMPTE frame rate"));
        }
        if ticks_per_frame == 0 {
            return Err(CodecError::Format("zero SMPTE ticks per frame"));
        }
        TimeDivision::Smpte {
            frames_per_second,
            ticks_per_frame,
        }
    } else {
        if raw_division == 0 {
            return Err(CodecError::Format("zero time division"));
        }
        TimeDivision::Metrical(raw_division)
    };

    let mut tracks = Vec::new();
    let mut at = 8 + header_length;
    while at + 8 <= data.len() {
        let kind = &data[at..at + 4];
        let length = usize::try_from(be32(&data[at + 4..at + 8]))
            .map_err(|_| CodecError::Format("track length"))?;
        let start = at + 8;
        let end = start
            .checked_add(length)
            .filter(|end| *end <= data.len())
            .ok_or(CodecError::Format("truncated track"))?;
        if kind != TRACK {
            // Unknown chunks are skipped, as the specification allows.
            at = end;
            continue;
        }
        tracks.push(parse_track(&data[start..end])?);
        at = end;
    }
    if tracks.len() != usize::from(declared) {
        return Err(CodecError::Format("track count does not match the header"));
    }
    if tracks.is_empty() {
        return Err(CodecError::Format("no track chunk"));
    }
    Ok(Smf {
        format,
        division,
        tracks,
    })
}

fn parse_track(data: &[u8]) -> Result<Vec<Event>, CodecError> {
    let mut events = Vec::new();
    let mut at = 0usize;
    let mut tick = 0u64;
    let mut running: Option<u8> = None;
    while at < data.len() {
        tick += u64::from(variable(data, &mut at)?);
        let first = *data.get(at).ok_or(CodecError::Format("truncated event"))?;
        let status = if first & 0x80 != 0 {
            at += 1;
            if first < 0xf0 {
                running = Some(first);
            }
            first
        } else {
            running.ok_or(CodecError::Format("running status without a status byte"))?
        };
        let kind = match status {
            0xff => {
                let meta = *data
                    .get(at)
                    .ok_or(CodecError::Format("truncated meta event"))?;
                at += 1;
                let length = usize::try_from(variable(data, &mut at)?)
                    .map_err(|_| CodecError::Format("meta length"))?;
                let end = at
                    .checked_add(length)
                    .filter(|end| *end <= data.len())
                    .ok_or(CodecError::Format("truncated meta event"))?;
                let payload = data[at..end].to_vec();
                at = end;
                EventKind::Meta {
                    kind: meta,
                    data: payload,
                }
            }
            0xf0 | 0xf7 => {
                let length = usize::try_from(variable(data, &mut at)?)
                    .map_err(|_| CodecError::Format("system exclusive length"))?;
                let end = at
                    .checked_add(length)
                    .filter(|end| *end <= data.len())
                    .ok_or(CodecError::Format("truncated system exclusive event"))?;
                let payload = data[at..end].to_vec();
                at = end;
                EventKind::SysEx(payload)
            }
            _ => {
                let channel = status & 0x0f;
                let high = status & 0xf0;
                let data1 = *data
                    .get(at)
                    .ok_or(CodecError::Format("truncated channel event"))?
                    & 0x7f;
                at += 1;
                match high {
                    0xc0 => EventKind::Program {
                        channel,
                        program: data1,
                    },
                    0xd0 => EventKind::ChannelPressure {
                        channel,
                        pressure: data1,
                    },
                    _ => {
                        let data2 = *data
                            .get(at)
                            .ok_or(CodecError::Format("truncated channel event"))?
                            & 0x7f;
                        at += 1;
                        match high {
                            0x80 => EventKind::NoteOff {
                                channel,
                                key: data1,
                                velocity: data2,
                            },
                            0x90 => EventKind::NoteOn {
                                channel,
                                key: data1,
                                velocity: data2,
                            },
                            0xa0 => EventKind::PolyPressure {
                                channel,
                                key: data1,
                                pressure: data2,
                            },
                            0xb0 => EventKind::Control {
                                channel,
                                controller: data1,
                                value: data2,
                            },
                            0xe0 => EventKind::PitchBend {
                                channel,
                                value: u16::from(data1) | (u16::from(data2) << 7),
                            },
                            _ => return Err(CodecError::Format("unknown channel message")),
                        }
                    }
                }
            }
        };
        events.push(Event { tick, kind });
    }
    Ok(events)
}

impl Smf {
    /// The tempo map, in tick order. It starts from the default 120 beats per
    /// minute when the file sets no tempo.
    pub fn tempo_map(&self) -> Vec<TempoChange> {
        let mut changes = vec![TempoChange {
            tick: 0,
            micros_per_quarter: 500_000,
        }];
        for track in &self.tracks {
            for event in track {
                if let EventKind::Meta { kind: 0x51, data } = &event.kind
                    && data.len() == 3
                {
                    let tempo =
                        (u32::from(data[0]) << 16) | (u32::from(data[1]) << 8) | u32::from(data[2]);
                    if tempo != 0 {
                        changes.push(TempoChange {
                            tick: event.tick,
                            micros_per_quarter: tempo,
                        });
                    }
                }
            }
        }
        changes.sort_by_key(|change| change.tick);
        changes.dedup_by(|a, b| {
            // Keep the tempo that a reader of the merged stream sees last.
            if a.tick == b.tick {
                b.micros_per_quarter = a.micros_per_quarter;
                true
            } else {
                false
            }
        });
        changes
    }

    /// All events of all tracks, sorted by tick. Events on the same tick keep
    /// their track order, and a note release is placed before a note start on
    /// the same tick so that a repeated note sounds once.
    pub fn merged(&self) -> Vec<Event> {
        let total: usize = self.tracks.iter().map(Vec::len).sum();
        let mut events = Vec::with_capacity(total);
        for track in &self.tracks {
            events.extend(track.iter().cloned());
        }
        events.sort_by(|a, b| {
            a.tick
                .cmp(&b.tick)
                .then_with(|| release_first(&a.kind).cmp(&release_first(&b.kind)))
        });
        events
    }
}

fn release_first(kind: &EventKind) -> u8 {
    match kind {
        EventKind::NoteOff { .. } => 0,
        EventKind::NoteOn { velocity: 0, .. } => 0,
        _ => 1,
    }
}

/// Convert a tick position to a sample position for a sample rate.
///
/// A metrical division follows the tempo map. An SMPTE division ignores it:
/// one second holds `frames_per_second * ticks_per_frame` ticks, and the
/// drop-frame rate 29 is exactly 30000/1001 frames per second.
pub fn samples_at(
    division: TimeDivision,
    tempo: &[TempoChange],
    tick: u64,
    sample_rate: u32,
) -> u64 {
    let seconds = match division {
        TimeDivision::Metrical(ticks_per_quarter) => {
            let ticks_per_quarter = u64::from(ticks_per_quarter.max(1));
            let mut seconds = 0f64;
            let mut done = 0u64;
            let mut current = 500_000u32;
            for change in tempo {
                if change.tick >= tick {
                    break;
                }
                if change.tick > done {
                    seconds += ticks_to_seconds(change.tick - done, current, ticks_per_quarter);
                    done = change.tick;
                }
                current = change.micros_per_quarter;
            }
            if tick > done {
                seconds += ticks_to_seconds(tick - done, current, ticks_per_quarter);
            }
            seconds
        }
        TimeDivision::Smpte {
            frames_per_second,
            ticks_per_frame,
        } => {
            let frames = if frames_per_second == 29 {
                30_000.0 / 1001.0
            } else {
                f64::from(frames_per_second)
            };
            tick as f64 / (f64::from(ticks_per_frame) * frames)
        }
    };
    (seconds * f64::from(sample_rate)).round() as u64
}

fn ticks_to_seconds(ticks: u64, micros_per_quarter: u32, ticks_per_quarter: u64) -> f64 {
    ticks as f64 * f64::from(micros_per_quarter) / 1_000_000.0 / ticks_per_quarter as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(format: u16, tracks: u16, division: u16) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(HEADER);
        data.extend_from_slice(&6u32.to_be_bytes());
        data.extend_from_slice(&format.to_be_bytes());
        data.extend_from_slice(&tracks.to_be_bytes());
        data.extend_from_slice(&division.to_be_bytes());
        data
    }

    fn track(events: &[u8]) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(TRACK);
        data.extend_from_slice(&(events.len() as u32).to_be_bytes());
        data.extend_from_slice(events);
        data
    }

    #[test]
    fn reads_running_status_and_meta() {
        let events = [
            0x00, 0x90, 0x3c, 0x40, // note on
            0x60, 0x3c, 0x00, // running status, note on with zero velocity
            0x00, 0xff, 0x51, 0x03, 0x07, 0xa1, 0x20, // tempo 500000
            0x00, 0xff, 0x2f, 0x00, // end of track
        ];
        let mut data = header(0, 1, 480);
        data.extend_from_slice(&track(&events));
        let smf = parse(&data).expect("parsed");
        assert_eq!(smf.tracks[0].len(), 4);
        assert_eq!(
            smf.tracks[0][1].kind,
            EventKind::NoteOn {
                channel: 0,
                key: 0x3c,
                velocity: 0
            }
        );
        assert_eq!(smf.tracks[0][1].tick, 0x60);
        let tempo = smf.tempo_map();
        assert_eq!(tempo[0].micros_per_quarter, 500_000);
        assert_eq!(
            smf.division,
            TimeDivision::Metrical(480),
            "the header division"
        );
        assert_eq!(
            samples_at(TimeDivision::Metrical(480), &tempo, 480, 48_000),
            24_000
        );
        assert_eq!(
            samples_at(TimeDivision::Metrical(480), &tempo, 960, 48_000),
            48_000
        );
    }

    #[test]
    fn reads_smpte_division_and_ignores_the_tempo_map() {
        let events = [
            0x00, 0xff, 0x51, 0x03, 0x03, 0xd0, 0x90, // 240 beats per minute
            0x00, 0xff, 0x2f, 0x00,
        ];
        let mut data = header(0, 1, 0xe728); // -25 frames per second, 40 ticks per frame
        data.extend_from_slice(&track(&events));
        let smf = parse(&data).expect("parsed");
        assert_eq!(
            smf.division,
            TimeDivision::Smpte {
                frames_per_second: 25,
                ticks_per_frame: 40,
            }
        );
        let tempo = smf.tempo_map();
        assert_eq!(samples_at(smf.division, &tempo, 1000, 48_000), 48_000);
        assert_eq!(samples_at(smf.division, &tempo, 250, 48_000), 12_000);
    }

    #[test]
    fn reads_the_other_smpte_frame_rates() {
        for (raw, frames, one_second) in [(0xe81eu16, 24u8, 720u64), (0xe228, 30, 1200)] {
            let mut data = header(0, 1, raw);
            data.extend_from_slice(&track(&[0x00, 0xff, 0x2f, 0x00]));
            let smf = parse(&data).expect("parsed");
            assert_eq!(
                smf.division,
                TimeDivision::Smpte {
                    frames_per_second: frames,
                    ticks_per_frame: (raw & 0xff) as u8,
                }
            );
            assert_eq!(samples_at(smf.division, &[], one_second, 48_000), 48_000);
        }
    }

    #[test]
    fn smpte_drop_frame_is_30000_over_1001() {
        let division = TimeDivision::Smpte {
            frames_per_second: 29,
            ticks_per_frame: 25,
        };
        assert_eq!(samples_at(division, &[], 750, 48_000), 48_048);
    }

    #[test]
    fn refuses_an_unknown_smpte_rate_or_zero_ticks() {
        for division in [0xe600u16, 0xe700] {
            let mut data = header(0, 1, division);
            data.extend_from_slice(&track(&[0x00, 0xff, 0x2f, 0x00]));
            assert!(matches!(parse(&data), Err(CodecError::Format(_))));
        }
    }

    #[test]
    fn places_releases_before_starts_on_one_tick() {
        let events = [
            0x00, 0x90, 0x3c, 0x40, // start
            0x83, 0x60, 0x80, 0x3c, 0x40, // release at tick 480
            0x00, 0x90, 0x3c, 0x40, // restart at tick 480
            0x00, 0xff, 0x2f, 0x00,
        ];
        let mut data = header(0, 1, 480);
        data.extend_from_slice(&track(&events));
        let merged = parse(&data).expect("parsed").merged();
        assert!(matches!(merged[1].kind, EventKind::NoteOff { .. }));
        assert!(matches!(merged[2].kind, EventKind::NoteOn { .. }));
    }
}
