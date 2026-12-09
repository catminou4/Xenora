// SPDX-License-Identifier: GPL-3.0-or-later

//! Reader for SoundFont 2.01 banks.
//!
//! The bank is a RIFF file with the form type `sfbk` that holds three lists:
//! `INFO` (text), `sdta` (the sample pool) and `pdta` (the preset and
//! instrument tree). This module reads the hydra records `phdr`, `pbag`,
//! `pgen`, `pmod`, `inst`, `ibag`, `igen`, `imod` and `shdr`, and flattens the
//! preset tree into one list of playable regions per preset.
//!
//! Two rules keep the flattening simple and are applied everywhere:
//!
//! - a generator value comes from the instrument zone; a preset zone value is
//!   added for the attenuation, pan, coarse and fine tune, volume envelope
//!   times, sustain level, key-number hold and decay scaling and scale tuning,
//!   because preset generators are relative (section 8.5);
//! - a region plays when the key and the velocity fall inside both the preset
//!   zone range and the instrument zone range.
//!
//! Modulators (`pmod`, `imod`) are attached to the region that owns them: the
//! instrument list first, then the preset list, where an identical preset
//! modulator (same source, destination, amount source and transform) adds its
//! amount to the instrument one and any other preset modulator is appended.
//! An instrument modulator replaces an identical default in the synthesiser.
//! The synthesiser applies the combined list per voice. The `smpl` chunk holds 16-bit little-endian samples.
//! An optional `sm24` chunk holds the low eight bits of 24-bit samples, so one
//! pool sample is `smpl + sm24 / 256` in 16-bit units. The chunk is used only
//! when `ifil` declares version 2.04 or later and its size is one byte per
//! sample, or one byte more when the sample count is odd; otherwise the bank
//! renders from `smpl` alone, as the specification requires.

use crate::CodecError;

/// One `shdr` record: a sample in the pool.
#[derive(Clone, Debug)]
pub struct SampleHeader {
    /// The record name, trimmed.
    pub name: String,
    /// First sample of the pool used by this sample.
    pub start: u32,
    /// One past the last sample.
    pub end: u32,
    /// Loop start, in pool samples.
    pub loop_start: u32,
    /// Loop end, in pool samples.
    pub loop_end: u32,
    /// Sample rate of the recorded material.
    pub sample_rate: u32,
    /// Key that plays the sample at its own rate.
    pub root_key: u8,
    /// Fine correction of the root key, in cents.
    pub correction: i8,
    /// The kind of sample: mono, right, left, linked or ROM.
    pub sample_type: u16,
}

/// One `pmod` or `imod` record: a modulation rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modulator {
    /// Source enumeration: index, CC flag, direction and polarity bits, and
    /// the curve in bits 10 to 15.
    pub source: u16,
    /// Destination generator number.
    pub destination: u16,
    /// Amount, in the destination's units.
    pub amount: i16,
    /// Secondary source enumeration, or zero for no secondary source.
    pub amount_source: u16,
    /// Transform: 0 linear, 2 absolute value.
    pub transform: u16,
}

/// One playable zone of a preset.
#[derive(Clone, Debug)]
pub struct Region {
    /// Lowest key that plays this region.
    pub key_low: u8,
    /// Highest key that plays this region.
    pub key_high: u8,
    /// Lowest velocity that plays this region.
    pub vel_low: u8,
    /// Highest velocity that plays this region.
    pub vel_high: u8,
    /// Index into [`SoundFont::samples`].
    pub sample: usize,
    /// First pool sample of the region.
    pub start: usize,
    /// One past the last pool sample of the region.
    pub end: usize,
    /// Loop start, in pool samples.
    pub loop_start: usize,
    /// Loop end, in pool samples.
    pub loop_end: usize,
    /// 0 for no loop, 1 for a continuous loop, 3 for a loop that ends on
    /// release.
    pub loop_mode: u16,
    /// Key that plays the sample at its own rate.
    pub root_key: u8,
    /// Sample rate of the recorded material.
    pub sample_rate: u32,
    /// Coarse and fine tuning, in cents.
    pub tune: f32,
    /// Scale tuning, in cents per key.
    pub scale: f32,
    /// Attenuation from the initial attenuation generator, in centibels.
    pub attenuation: f32,
    /// Stereo position, in tenths of a percent from -500 (left) to 500.
    pub pan: f32,
    /// Volume envelope delay, in timecents of a second.
    pub delay: f32,
    /// Volume envelope attack, in timecents of a second.
    pub attack: f32,
    /// Volume envelope hold, in timecents of a second.
    pub hold: f32,
    /// Volume envelope decay, in timecents of a second.
    pub decay: f32,
    /// Sustain level as attenuation, in centibels.
    pub sustain: f32,
    /// Volume envelope release, in timecents of a second.
    pub release: f32,
    /// Key-number scaling of the hold time, in timecents per key.
    pub keynum_to_hold: f32,
    /// Key-number scaling of the decay time, in timecents per key.
    pub keynum_to_decay: f32,
    /// Low-pass cutoff, in absolute cents above 8.176 Hz.
    pub filter_fc: f32,
    /// Low-pass resonance at the cutoff, in centibels.
    pub filter_q: f32,
    /// Vibrato LFO rate, in absolute cents above 8.176 Hz.
    pub vib_rate: f32,
    /// Modulators of this region, instrument list then preset list.
    pub modulators: Vec<Modulator>,
}

/// One preset with its flattened regions.
#[derive(Clone, Debug)]
pub struct Preset {
    /// The record name, trimmed.
    pub name: String,
    /// Bank number; 128 is the percussion bank.
    pub bank: u16,
    /// Program number from 0 to 127.
    pub program: u16,
    /// The regions this preset plays.
    pub regions: Vec<Region>,
}

/// A parsed SoundFont bank.
#[derive(Clone, Debug)]
pub struct SoundFont {
    /// Every preset, in file order.
    pub presets: Vec<Preset>,
    /// Every sample header, in file order.
    pub samples: Vec<SampleHeader>,
    /// The `sdta` sample pool as 16-bit values.
    pub sample_data: Vec<i16>,
    /// The low eight bits of each pool sample from `sm24`, one byte per
    /// sample; empty when the bank has no `sm24` chunk.
    pub sample_low: Vec<u8>,
}

fn le16(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn le32(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

fn name_of(record: &[u8]) -> String {
    let end = record[..20]
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(20);
    String::from_utf8_lossy(&record[..end])
        .trim_end()
        .to_string()
}

/// Walk the chunks of a RIFF body and return the payload of the first chunk
/// with the requested identifier. A `LIST` chunk matches on its form type.
fn chunk<'a>(data: &'a [u8], want: &[u8; 4], list: bool) -> Option<&'a [u8]> {
    let mut at = 0usize;
    while at + 8 <= data.len() {
        let id = &data[at..at + 4];
        let size = usize::try_from(le32(data, at + 4)).ok()?;
        let start = at + 8;
        let end = start.checked_add(size)?;
        if end > data.len() {
            return None;
        }
        if list {
            if id == b"LIST" && size >= 4 && &data[start..start + 4] == want {
                return Some(&data[start + 4..end]);
            }
        } else if id == want {
            return Some(&data[start..end]);
        }
        at = end + (size & 1);
    }
    None
}

/// A RIFF list holds one form type and then chunks.
fn list<'a>(data: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    chunk(data, kind, true)
}

fn records<'a>(data: &'a [u8], id: &[u8; 4], size: usize) -> Result<Vec<&'a [u8]>, CodecError> {
    let body = chunk(data, id, false).ok_or(CodecError::Format("missing hydra record list"))?;
    if body.len() % size != 0 {
        return Err(CodecError::Format("hydra record list has a partial record"));
    }
    Ok(body.chunks_exact(size).collect())
}

/// One generator list entry: the operand and its amount.
type Generators = Vec<(u16, i16)>;

fn value_of(values: &[(u16, i16)], operand: u16, default: i16) -> i16 {
    values
        .iter()
        .rev()
        .find(|(op, _)| *op == operand)
        .map_or(default, |(_, value)| *value)
}

fn identical(a: &Modulator, b: &Modulator) -> bool {
    a.source == b.source
        && a.destination == b.destination
        && a.amount_source == b.amount_source
        && a.transform == b.transform
}

/// Attach a region modulator: an identical entry is replaced, any other is
/// appended.
pub(crate) fn attach_modulator(list: &mut Vec<Modulator>, modulator: Modulator) {
    match list.iter_mut().find(|old| identical(old, &modulator)) {
        Some(slot) => *slot = modulator,
        None => list.push(modulator),
    }
}

/// Merge a preset modulator: an identical instrument entry gets the amount
/// added with saturation, any other entry is appended (section 9.5).
fn add_modulator(list: &mut Vec<Modulator>, modulator: Modulator) {
    match list.iter_mut().find(|old| identical(old, &modulator)) {
        Some(slot) => slot.amount = slot.amount.saturating_add(modulator.amount),
        None => list.push(modulator),
    }
}

fn range_of(values: &[(u16, i16)], operand: u16) -> Option<(u8, u8)> {
    values
        .iter()
        .rev()
        .find(|(op, _)| *op == operand)
        .map(|(_, value)| ((*value & 0xff) as u8, ((*value as u16) >> 8) as u8))
}

impl SoundFont {
    /// Read a SoundFont 2.01 bank.
    pub fn parse(data: &[u8]) -> Result<Self, CodecError> {
        if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"sfbk" {
            return Err(CodecError::Format("not a SoundFont 2 RIFF file"));
        }
        let total = usize::try_from(le32(data, 4)).map_err(|_| CodecError::Format("RIFF size"))?;
        let end = (8 + total).min(data.len());
        if end < 12 {
            return Err(CodecError::Format("short RIFF chunk"));
        }
        let body = &data[12..end];

        let pdta = list(body, b"pdta").ok_or(CodecError::Format("missing pdta list"))?;
        let sdta = list(body, b"sdta");
        let version = list(body, b"INFO")
            .and_then(|info| chunk(info, b"ifil", false))
            .filter(|record| record.len() >= 4)
            .map_or((2, 1), |record| (le16(record, 0), le16(record, 2)));

        let mut sample_data = Vec::new();
        let mut sample_low = Vec::new();
        if let Some(sdta) = sdta
            && let Some(smpl) = chunk(sdta, b"smpl", false)
        {
            sample_data.reserve(smpl.len() / 2);
            for pair in smpl.as_chunks::<2>().0 {
                sample_data.push(i16::from_le_bytes(*pair));
            }
            if let Some(sm24) = chunk(sdta, b"sm24", false)
                && uses_sm24(version, sample_data.len(), sm24.len())
            {
                sample_low.extend_from_slice(&sm24[..sample_data.len()]);
            }
        }

        let samples: Vec<SampleHeader> = records(pdta, b"shdr", 46)?
            .into_iter()
            .map(|record| SampleHeader {
                name: name_of(record),
                start: le32(record, 20),
                end: le32(record, 24),
                loop_start: le32(record, 28),
                loop_end: le32(record, 32),
                sample_rate: le32(record, 36),
                root_key: record[40],
                correction: record[41] as i8,
                sample_type: le16(record, 44),
            })
            .collect();

        let phdr = records(pdta, b"phdr", 38)?;
        let pbag = records(pdta, b"pbag", 4)?;
        let pgen = chunk(pdta, b"pgen", false).ok_or(CodecError::Format("missing pgen"))?;
        let inst = records(pdta, b"inst", 22)?;
        let ibag = records(pdta, b"ibag", 4)?;
        let igen = chunk(pdta, b"igen", false).ok_or(CodecError::Format("missing igen"))?;
        let pmod = records(pdta, b"pmod", 10)?;
        let imod = records(pdta, b"imod", 10)?;
        let modulator_of = |record: &[u8]| Modulator {
            source: le16(record, 0),
            destination: le16(record, 2),
            amount: le16(record, 4) as i16,
            amount_source: le16(record, 6),
            transform: le16(record, 8),
        };
        if phdr.len() < 2 || inst.len() < 2 {
            return Err(CodecError::Format("no presets or instruments"));
        }

        let bag_generators = |pgen: &[u8], from: usize, to: usize| -> Generators {
            let mut values = Vec::new();
            for index in from..to {
                let at = index * 4;
                if at + 4 <= pgen.len() {
                    values.push((le16(pgen, at), le16(pgen, at + 2) as i16));
                }
            }
            values
        };

        let mut presets = Vec::new();
        for index in 0..phdr.len() - 1 {
            let record = phdr[index];
            let name = name_of(record);
            let program = le16(record, 20);
            let bank = le16(record, 22);
            let from = usize::from(le16(record, 24));
            let to = usize::from(le16(phdr[index + 1], 24));
            let mut regions = Vec::new();
            for zone in from..to.min(pbag.len()) {
                let zone_record = pbag[zone];
                let gen_from = usize::from(le16(zone_record, 0));
                let gen_to = if zone + 1 < pbag.len() {
                    usize::from(le16(pbag[zone + 1], 0))
                } else {
                    pgen.len() / 4
                };
                let preset_gens = bag_generators(pgen, gen_from, gen_to);
                let preset_mod_from = usize::from(le16(zone_record, 2));
                let preset_mod_to = if zone + 1 < pbag.len() {
                    usize::from(le16(pbag[zone + 1], 2))
                } else {
                    pmod.len()
                };
                let preset_mods: Vec<Modulator> = pmod
                    .get(preset_mod_from..preset_mod_to.min(pmod.len()))
                    .map(|slice| slice.iter().map(|record| modulator_of(record)).collect())
                    .unwrap_or_default();
                let instrument = value_of(&preset_gens, 41, -1);
                if instrument < 0 || usize::from(instrument as u16) + 1 >= inst.len() {
                    continue;
                }
                let instrument = usize::from(instrument as u16);
                let preset_keys = range_of(&preset_gens, 43);
                let preset_vels = range_of(&preset_gens, 44);
                let instrument_record = inst[instrument];
                let bag_from = usize::from(le16(instrument_record, 20));
                let bag_to = usize::from(le16(inst[instrument + 1], 20));
                for zone_index in bag_from..bag_to.min(ibag.len()) {
                    let ibag_record = ibag[zone_index];
                    let gen_from = usize::from(le16(ibag_record, 0));
                    let gen_to = if zone_index + 1 < ibag.len() {
                        usize::from(le16(ibag[zone_index + 1], 0))
                    } else {
                        igen.len() / 4
                    };
                    let gens = bag_generators(igen, gen_from, gen_to);
                    let mod_from = usize::from(le16(ibag_record, 2));
                    let mod_to = if zone_index + 1 < ibag.len() {
                        usize::from(le16(ibag[zone_index + 1], 2))
                    } else {
                        imod.len()
                    };
                    let mut modulators: Vec<Modulator> = imod
                        .get(mod_from..mod_to.min(imod.len()))
                        .map(|slice| slice.iter().map(|record| modulator_of(record)).collect())
                        .unwrap_or_default();
                    // A preset modulator is relative to an identical
                    // instrument modulator (same source, destination, amount
                    // source and transform); its amount adds (section 9.5).
                    for modulator in &preset_mods {
                        add_modulator(&mut modulators, *modulator);
                    }
                    let sample_index = value_of(&gens, 53, -1);
                    if sample_index < 0 || usize::from(sample_index as u16) >= samples.len() {
                        continue;
                    }
                    let sample_index = usize::from(sample_index as u16);
                    let header = &samples[sample_index];
                    if header.end <= header.start || header.sample_rate == 0 {
                        continue;
                    }
                    let pool_end = usize::try_from(header.end)
                        .unwrap_or(0)
                        .min(sample_data.len());
                    let pool_start = usize::try_from(header.start).unwrap_or(0).min(pool_end);
                    if pool_end <= pool_start {
                        continue;
                    }
                    let mut region = Region {
                        key_low: 0,
                        key_high: 127,
                        vel_low: 0,
                        vel_high: 127,
                        sample: sample_index,
                        start: pool_start,
                        end: pool_end,
                        loop_start: usize::try_from(header.loop_start).unwrap_or(pool_start),
                        loop_end: usize::try_from(header.loop_end).unwrap_or(pool_end),
                        loop_mode: value_of(&gens, 54, 0).max(0) as u16,
                        root_key: header.root_key,
                        sample_rate: header.sample_rate,
                        tune: f32::from(value_of(&gens, 51, 0))
                            .mul_add(100.0, f32::from(value_of(&gens, 52, 0)))
                            + f32::from(header.correction),
                        scale: f32::from(value_of(&gens, 56, 100)),
                        attenuation: f32::from(value_of(&gens, 48, 0)),
                        pan: f32::from(value_of(&gens, 15, 0)),
                        delay: f32::from(value_of(&gens, 33, -12000)),
                        attack: f32::from(value_of(&gens, 34, -12000)),
                        hold: f32::from(value_of(&gens, 35, -12000)),
                        decay: f32::from(value_of(&gens, 36, -12000)),
                        sustain: f32::from(value_of(&gens, 37, 0)),
                        release: f32::from(value_of(&gens, 38, -12000)),
                        keynum_to_hold: f32::from(value_of(&gens, 39, 0)),
                        keynum_to_decay: f32::from(value_of(&gens, 40, 0)),
                        filter_fc: f32::from(value_of(&gens, 8, 13500)),
                        filter_q: f32::from(value_of(&gens, 9, 0)),
                        vib_rate: f32::from(value_of(&gens, 24, 0)),
                        modulators,
                    };
                    if let Some((low, high)) = range_of(&gens, 43) {
                        region.key_low = low;
                        region.key_high = high;
                    }
                    if let Some((low, high)) = range_of(&gens, 44) {
                        region.vel_low = low;
                        region.vel_high = high;
                    }
                    if let Some((low, high)) = preset_keys {
                        region.key_low = region.key_low.max(low);
                        region.key_high = region.key_high.min(high);
                    }
                    if let Some((low, high)) = preset_vels {
                        region.vel_low = region.vel_low.max(low);
                        region.vel_high = region.vel_high.min(high);
                    }
                    let root = value_of(&gens, 58, 0);
                    if root > 0 {
                        region.root_key = root as u8;
                    }
                    region.attenuation += f32::from(value_of(&preset_gens, 48, 0));
                    region.pan += f32::from(value_of(&preset_gens, 15, 0));
                    // Preset generators are relative to the instrument zone,
                    // so every envelope value adds (section 8.5).
                    for (operand, field) in [
                        (33u16, &mut region.delay),
                        (34, &mut region.attack),
                        (35, &mut region.hold),
                        (36, &mut region.decay),
                        (37, &mut region.sustain),
                        (38, &mut region.release),
                        (39, &mut region.keynum_to_hold),
                        (40, &mut region.keynum_to_decay),
                    ] {
                        if let Some((_, value)) =
                            preset_gens.iter().rev().find(|(op, _)| *op == operand)
                        {
                            *field += f32::from(*value);
                        }
                    }
                    region.tune += f32::from(value_of(&preset_gens, 51, 0)) * 100.0
                        + f32::from(value_of(&preset_gens, 52, 0));
                    // Section 8.5: preset generator values are relative to the
                    // instrument zone, so the scale tuning adds as well.
                    region.scale += f32::from(value_of(&preset_gens, 56, 0));
                    let start_offset =
                        i32::from(value_of(&gens, 0, 0)) + i32::from(value_of(&gens, 4, 0)) * 32768;
                    let end_offset = i32::from(value_of(&gens, 1, 0))
                        + i32::from(value_of(&gens, 50, 0)) * 32768;
                    let loop_start_offset = i32::from(value_of(&gens, 2, 0))
                        + i32::from(value_of(&gens, 45, 0)) * 32768;
                    let loop_end_offset = i32::from(value_of(&gens, 3, 0))
                        + i32::from(value_of(&gens, 50, 0)) * 32768;
                    region.start = offset(region.start, start_offset, 0, sample_data.len());
                    region.end =
                        offset(region.end, end_offset, region.start + 1, sample_data.len());
                    region.loop_start = offset(
                        region.loop_start,
                        loop_start_offset,
                        region.start,
                        region.end,
                    );
                    region.loop_end = offset(
                        region.loop_end,
                        loop_end_offset,
                        region.loop_start + 1,
                        region.end,
                    );
                    if region.end <= region.start {
                        continue;
                    }
                    regions.push(region);
                }
            }
            if !regions.is_empty() {
                presets.push(Preset {
                    name,
                    bank,
                    program,
                    regions,
                });
            }
        }
        if presets.is_empty() {
            return Err(CodecError::Format("no playable preset"));
        }
        Ok(Self {
            presets,
            samples,
            sample_data,
            sample_low,
        })
    }

    /// The pool sample at `index`, in 16-bit units.
    ///
    /// A 16-bit bank returns the `smpl` value. When `sm24` is present the
    /// sample is 24 bits wide: `smpl` holds the high sixteen and the result is
    /// `smpl + sm24 / 256`, so the 16-bit part keeps its old value and the low
    /// byte adds less than one unit.
    pub fn sample_value(&self, index: usize) -> f32 {
        let high = f32::from(self.sample_data.get(index).copied().unwrap_or(0));
        let low = f32::from(self.sample_low.get(index).copied().unwrap_or(0));
        high + low / 256.0
    }

    /// The first preset with this bank and program.
    pub fn find(&self, bank: u16, program: u16) -> Option<&Preset> {
        self.presets
            .iter()
            .find(|preset| preset.bank == bank && preset.program == program)
    }
}

/// Whether the `sm24` chunk describes the pool, by the rules of the 2.04
/// specification: the file must declare version 2.04 or later, and the chunk
/// must hold one byte per sample, or one more when the sample count is odd.
/// In every other case the chunk is ignored and the bank plays `smpl` alone.
fn uses_sm24(version: (u16, u16), samples: usize, low: usize) -> bool {
    version >= (2, 4) && (low == samples || (samples % 2 == 1 && low == samples + 1))
}

fn offset(base: usize, delta: i32, low: usize, high: usize) -> usize {
    let moved = base as i64 + i64::from(delta);
    moved.clamp(low as i64, high as i64) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_modulators_add_to_identical_instrument_entries() {
        let base = Modulator {
            source: 0x0081,
            destination: 6,
            amount: 25,
            amount_source: 0,
            transform: 0,
        };
        let mut list = vec![base];
        add_modulator(&mut list, Modulator { amount: 25, ..base });
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].amount, 50);
        add_modulator(
            &mut list,
            Modulator {
                amount_source: 0x0010,
                ..base
            },
        );
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].amount, 25);
        add_modulator(
            &mut list,
            Modulator {
                amount: i16::MAX,
                ..base
            },
        );
        assert_eq!(list[0].amount, i16::MAX);
    }

    #[test]
    fn region_modulators_replace_identical_defaults() {
        let base = Modulator {
            source: 0x0081,
            destination: 6,
            amount: 50,
            amount_source: 0,
            transform: 0,
        };
        let mut list = vec![base];
        attach_modulator(
            &mut list,
            Modulator {
                amount: 100,
                ..base
            },
        );
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].amount, 100);
        attach_modulator(
            &mut list,
            Modulator {
                transform: 2,
                ..base
            },
        );
        assert_eq!(list.len(), 2);
    }

    #[test]
    fn reads_ranges_values_and_offsets() {
        assert_eq!(range_of(&[(43, 0x7f3c)], 43), Some((0x3c, 0x7f)));
        assert_eq!(value_of(&[(48, 100), (48, 200)], 48, 0), 200);
        assert_eq!(value_of(&[], 48, -1), -1);
        assert_eq!(offset(10, -5, 0, 100), 5);
        assert_eq!(offset(10, 500, 0, 100), 100);
        assert_eq!(offset(0, -5, 0, 100), 0);
    }

    #[test]
    fn sm24_is_used_only_when_the_spec_allows() {
        assert!(uses_sm24((2, 4), 128, 128));
        assert!(!uses_sm24((2, 1), 128, 128));
        assert!(!uses_sm24((2, 3), 128, 128));
        assert!(!uses_sm24((2, 4), 128, 127));
        assert!(uses_sm24((2, 4), 127, 127));
        assert!(uses_sm24((2, 4), 127, 128));
        assert!(!uses_sm24((2, 4), 127, 129));
    }

    #[test]
    fn sample_value_reads_the_low_byte() {
        let font = SoundFont {
            presets: Vec::new(),
            samples: Vec::new(),
            sample_data: vec![1000, -1000, 0],
            sample_low: vec![128, 64],
        };
        assert!((font.sample_value(0) - 1000.5).abs() < 1e-6);
        assert!((font.sample_value(1) + 999.75).abs() < 1e-6);
        assert!((font.sample_value(2) - 0.0).abs() < 1e-6);
        assert!((font.sample_value(9) - 0.0).abs() < 1e-6);
    }

    #[test]
    fn walks_riff_chunks() {
        let mut data = Vec::new();
        data.extend_from_slice(b"RIFF");
        data.extend_from_slice(&12u32.to_le_bytes());
        data.extend_from_slice(b"LIST");
        data.extend_from_slice(&8u32.to_le_bytes());
        data.extend_from_slice(b"pdta");
        data.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(list(&data[8..], b"pdta"), Some(&data[20..24][..]));
        assert_eq!(list(&data[8..], b"INFO"), None);
        assert_eq!(chunk(&data[8..], b"pdta", false), None);
    }
}
