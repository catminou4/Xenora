// SPDX-License-Identifier: GPL-3.0-or-later

//! ITU-T G.711 A-law and µ-law companding, bit exact in both directions.
//!
//! The tables and the bit order follow ITU-T Recommendation G.711 (1988):
//! eight magnitude segments of sixteen levels, logarithmic segment spacing,
//! and the sign bit inverts all seven magnitude bits. A-law codes alternate
//! their value bits (`0x55`), and µ-law codes invert every bit after the sign
//! decision.
//!
//! The encoder uses the 14-bit µ-law input (`sample >> 2`) and the 13-bit
//! A-law input (`sample >> 3`) that G.711 defines for 16-bit linear input, and
//! it clips at the segment-8 limit exactly as the recommendation states.

/// `WAVE_FORMAT_MULAW` companded bytes decode to these values.
/// Magnitude limits of the µ-law segments, as 14-bit values.
const MULAW_SEGMENT_END: [i32; 8] = [0x3F, 0x7F, 0xFF, 0x1FF, 0x3FF, 0x7FF, 0xFFF, 0x1FFF];
/// Magnitude limits of the A-law segments, as 13-bit values.
const ALAW_SEGMENT_END: [i32; 8] = [0x1F, 0x3F, 0x7F, 0xFF, 0x1FF, 0x3FF, 0x7FF, 0xFFF];
/// µ-law bias, in 16-bit linear units.
const MULAW_BIAS: i32 = 0x84;
/// Largest µ-law magnitude before the bias is added, in 14-bit units.
const MULAW_CLIP: i32 = 8159;
/// Largest A-law magnitude, in 13-bit units.
const ALAW_CLIP: i32 = 4095;

/// Encode one 16-bit linear sample to an ITU-T G.711 µ-law code.
pub fn encode_mulaw(sample: i16) -> u8 {
    let magnitude = i32::from(sample) >> 2;
    let (magnitude, mask) = if magnitude < 0 {
        (-magnitude, 0x7Fu8)
    } else {
        (magnitude, 0xFFu8)
    };
    let magnitude = magnitude.min(MULAW_CLIP) + (MULAW_BIAS >> 2);
    let segment = segment_of(magnitude, &MULAW_SEGMENT_END);
    let code = if segment >= 8 {
        0x7F
    } else {
        (segment as u8) << 4 | ((magnitude >> (segment + 1)) & 0xF) as u8
    };
    code ^ mask
}

/// Decode one ITU-T G.711 µ-law code to a 16-bit linear sample.
pub fn decode_mulaw(code: u8) -> i16 {
    let value = !code;
    let mut magnitude = (i32::from(value & 0x0F) << 3) + MULAW_BIAS;
    magnitude <<= (value & 0x70) >> 4;
    let sample = if value & 0x80 != 0 {
        MULAW_BIAS - magnitude
    } else {
        magnitude - MULAW_BIAS
    };
    sample as i16
}

/// Encode one 16-bit linear sample to an ITU-T G.711 A-law code.
pub fn encode_alaw(sample: i16) -> u8 {
    let scaled = i32::from(sample) >> 3;
    let (magnitude, mask) = if scaled >= 0 {
        (scaled, 0xD5u8)
    } else {
        (-scaled - 1, 0x55u8)
    };
    let magnitude = magnitude.min(ALAW_CLIP);
    let segment = segment_of(magnitude, &ALAW_SEGMENT_END);
    let code = if segment >= 8 {
        0x7F
    } else {
        let low = if segment < 2 {
            (magnitude >> 1) & 0xF
        } else {
            (magnitude >> segment) & 0xF
        };
        (segment as u8) << 4 | low as u8
    };
    code ^ mask
}

/// Decode one ITU-T G.711 A-law code to a 16-bit linear sample.
pub fn decode_alaw(code: u8) -> i16 {
    let value = code ^ 0x55;
    let mut magnitude = (i32::from(value & 0x0F) << 4) + 8;
    match (value & 0x70) >> 4 {
        0 => {}
        1 => magnitude += 0x100,
        segment => magnitude = (magnitude + 0x100) << (segment - 1),
    }
    let sample = if value & 0x80 != 0 {
        magnitude
    } else {
        -magnitude
    };
    sample as i16
}

/// Encode 16-bit linear samples to µ-law bytes.
pub fn encode_mulaw_slice(samples: &[i16], out: &mut Vec<u8>) {
    out.extend(samples.iter().map(|&sample| encode_mulaw(sample)));
}

/// Decode µ-law bytes to 16-bit linear samples.
pub fn decode_mulaw_slice(bytes: &[u8], out: &mut Vec<i16>) {
    out.extend(bytes.iter().map(|&code| decode_mulaw(code)));
}

/// Encode 16-bit linear samples to A-law bytes.
pub fn encode_alaw_slice(samples: &[i16], out: &mut Vec<u8>) {
    out.extend(samples.iter().map(|&sample| encode_alaw(sample)));
}

/// Decode A-law bytes to 16-bit linear samples.
pub fn decode_alaw_slice(bytes: &[u8], out: &mut Vec<i16>) {
    out.extend(bytes.iter().map(|&code| decode_alaw(code)));
}

/// Index of the first segment whose limit covers `magnitude`, or 8 when the
/// magnitude exceeds every named segment.
fn segment_of(magnitude: i32, segment_end: &[i32; 8]) -> usize {
    segment_end
        .iter()
        .position(|&limit| magnitude <= limit)
        .unwrap_or(8)
}
