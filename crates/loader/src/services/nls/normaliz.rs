// SPDX-License-Identifier: GPL-3.0-or-later

//! Unicode normalization and IDN conversion.
//!
//! Canonical decomposition is carried for the Latin, Greek and Cyrillic
//! repertoire the locale catalogue emits; Hangul syllables decompose and
//! compose algorithmically, exactly as the Unicode Standard specifies. A
//! small compatibility table covers the ligatures, vulgar fractions and
//! fullwidth forms that document and UI text commonly uses. This is a bounded
//! repertoire, not the whole Unicode Character Database: a character outside
//! it is left unchanged, and `docs/runtime/nls-timezone.md` says so.
//!
//! Canonical ordering uses the combining classes of the marks in the table.
//! Composition applies the standard blocking rule. `NormalizationC`,
//! `NormalizationD`, `NormalizationKC` and `NormalizationKD` map onto those
//! two operations exactly as their definitions do.
//!
//! Punycode is the RFC 3492 bootstring algorithm, implemented directly with
//! checked arithmetic. The IDN wrappers apply it label by label with the
//! documented `xn--` prefix and the 63/255 length limits.

use super::ERROR_INVALID_NAME;

pub(crate) const NORMALIZATION_C: i32 = 1;
pub(crate) const NORMALIZATION_D: i32 = 2;
pub(crate) const NORMALIZATION_KC: i32 = 5;
pub(crate) const NORMALIZATION_KD: i32 = 6;

/// `(composed, base, combining mark)` for canonical two-unit decompositions.
const CANONICAL: &[(u16, u16, u16)] = &[
    (0x00C0, 0x0041, 0x0300),
    (0x00C1, 0x0041, 0x0301),
    (0x00C2, 0x0041, 0x0302),
    (0x00C3, 0x0041, 0x0303),
    (0x00C4, 0x0041, 0x0308),
    (0x00C5, 0x0041, 0x030A),
    (0x00C7, 0x0043, 0x0327),
    (0x00C8, 0x0045, 0x0300),
    (0x00C9, 0x0045, 0x0301),
    (0x00CA, 0x0045, 0x0302),
    (0x00CB, 0x0045, 0x0308),
    (0x00CC, 0x0049, 0x0300),
    (0x00CD, 0x0049, 0x0301),
    (0x00CE, 0x0049, 0x0302),
    (0x00CF, 0x0049, 0x0308),
    (0x00D1, 0x004E, 0x0303),
    (0x00D2, 0x004F, 0x0300),
    (0x00D3, 0x004F, 0x0301),
    (0x00D4, 0x004F, 0x0302),
    (0x00D5, 0x004F, 0x0303),
    (0x00D6, 0x004F, 0x0308),
    (0x00D9, 0x0055, 0x0300),
    (0x00DA, 0x0055, 0x0301),
    (0x00DB, 0x0055, 0x0302),
    (0x00DC, 0x0055, 0x0308),
    (0x00DD, 0x0059, 0x0301),
    (0x00E0, 0x0061, 0x0300),
    (0x00E1, 0x0061, 0x0301),
    (0x00E2, 0x0061, 0x0302),
    (0x00E3, 0x0061, 0x0303),
    (0x00E4, 0x0061, 0x0308),
    (0x00E5, 0x0061, 0x030A),
    (0x00E7, 0x0063, 0x0327),
    (0x00E8, 0x0065, 0x0300),
    (0x00E9, 0x0065, 0x0301),
    (0x00EA, 0x0065, 0x0302),
    (0x00EB, 0x0065, 0x0308),
    (0x00EC, 0x0069, 0x0300),
    (0x00ED, 0x0069, 0x0301),
    (0x00EE, 0x0069, 0x0302),
    (0x00EF, 0x0069, 0x0308),
    (0x00F1, 0x006E, 0x0303),
    (0x00F2, 0x006F, 0x0300),
    (0x00F3, 0x006F, 0x0301),
    (0x00F4, 0x006F, 0x0302),
    (0x00F5, 0x006F, 0x0303),
    (0x00F6, 0x006F, 0x0308),
    (0x00F9, 0x0075, 0x0300),
    (0x00FA, 0x0075, 0x0301),
    (0x00FB, 0x0075, 0x0302),
    (0x00FC, 0x0075, 0x0308),
    (0x00FD, 0x0079, 0x0301),
    (0x00FF, 0x0079, 0x0308),
    (0x0100, 0x0041, 0x0304),
    (0x0101, 0x0061, 0x0304),
    (0x0102, 0x0041, 0x0306),
    (0x0103, 0x0061, 0x0306),
    (0x0104, 0x0041, 0x0328),
    (0x0105, 0x0061, 0x0328),
    (0x0106, 0x0043, 0x0301),
    (0x0107, 0x0063, 0x0301),
    (0x0108, 0x0043, 0x0302),
    (0x0109, 0x0063, 0x0302),
    (0x010A, 0x0043, 0x0307),
    (0x010B, 0x0063, 0x0307),
    (0x010C, 0x0043, 0x030C),
    (0x010D, 0x0063, 0x030C),
    (0x010E, 0x0044, 0x030C),
    (0x010F, 0x0064, 0x030C),
    (0x0112, 0x0045, 0x0304),
    (0x0113, 0x0065, 0x0304),
    (0x0114, 0x0045, 0x0306),
    (0x0115, 0x0065, 0x0306),
    (0x0116, 0x0045, 0x0307),
    (0x0117, 0x0065, 0x0307),
    (0x0118, 0x0045, 0x0328),
    (0x0119, 0x0065, 0x0328),
    (0x011A, 0x0045, 0x030C),
    (0x011B, 0x0065, 0x030C),
    (0x011C, 0x0047, 0x0302),
    (0x011D, 0x0067, 0x0302),
    (0x011E, 0x0047, 0x0306),
    (0x011F, 0x0067, 0x0306),
    (0x0120, 0x0047, 0x0307),
    (0x0121, 0x0067, 0x0307),
    (0x0122, 0x0047, 0x0327),
    (0x0123, 0x0067, 0x0327),
    (0x0124, 0x0048, 0x0302),
    (0x0125, 0x0068, 0x0302),
    (0x0128, 0x0049, 0x0303),
    (0x0129, 0x0069, 0x0303),
    (0x012A, 0x0049, 0x0304),
    (0x012B, 0x0069, 0x0304),
    (0x012C, 0x0049, 0x0306),
    (0x012D, 0x0069, 0x0306),
    (0x012E, 0x0049, 0x0328),
    (0x012F, 0x0069, 0x0328),
    (0x0130, 0x0049, 0x0307),
    (0x0134, 0x004A, 0x0302),
    (0x0135, 0x006A, 0x0302),
    (0x0136, 0x004B, 0x0327),
    (0x0137, 0x006B, 0x0327),
    (0x0139, 0x004C, 0x0301),
    (0x013A, 0x006C, 0x0301),
    (0x013B, 0x004C, 0x0327),
    (0x013C, 0x006C, 0x0327),
    (0x013D, 0x004C, 0x030C),
    (0x013E, 0x006C, 0x030C),
    (0x0143, 0x004E, 0x0301),
    (0x0144, 0x006E, 0x0301),
    (0x0145, 0x004E, 0x0327),
    (0x0146, 0x006E, 0x0327),
    (0x0147, 0x004E, 0x030C),
    (0x0148, 0x006E, 0x030C),
    (0x014C, 0x004F, 0x0304),
    (0x014D, 0x006F, 0x0304),
    (0x014E, 0x004F, 0x0306),
    (0x014F, 0x006F, 0x0306),
    (0x0150, 0x004F, 0x030B),
    (0x0151, 0x006F, 0x030B),
    (0x0154, 0x0052, 0x0301),
    (0x0155, 0x0072, 0x0301),
    (0x0156, 0x0052, 0x0327),
    (0x0157, 0x0072, 0x0327),
    (0x0158, 0x0052, 0x030C),
    (0x0159, 0x0072, 0x030C),
    (0x015A, 0x0053, 0x0301),
    (0x015B, 0x0073, 0x0301),
    (0x015C, 0x0053, 0x0302),
    (0x015D, 0x0073, 0x0302),
    (0x015E, 0x0053, 0x0327),
    (0x015F, 0x0073, 0x0327),
    (0x0160, 0x0053, 0x030C),
    (0x0161, 0x0073, 0x030C),
    (0x0162, 0x0054, 0x0327),
    (0x0163, 0x0074, 0x0327),
    (0x0164, 0x0054, 0x030C),
    (0x0165, 0x0074, 0x030C),
    (0x0168, 0x0055, 0x0303),
    (0x0169, 0x0075, 0x0303),
    (0x016A, 0x0055, 0x0304),
    (0x016B, 0x0075, 0x0304),
    (0x016C, 0x0055, 0x0306),
    (0x016D, 0x0075, 0x0306),
    (0x016E, 0x0055, 0x030A),
    (0x016F, 0x0075, 0x030A),
    (0x0170, 0x0055, 0x030B),
    (0x0171, 0x0075, 0x030B),
    (0x0172, 0x0055, 0x0328),
    (0x0173, 0x0075, 0x0328),
    (0x0174, 0x0057, 0x0302),
    (0x0175, 0x0077, 0x0302),
    (0x0176, 0x0059, 0x0302),
    (0x0177, 0x0079, 0x0302),
    (0x0178, 0x0059, 0x0308),
    (0x0179, 0x005A, 0x0301),
    (0x017A, 0x007A, 0x0301),
    (0x017B, 0x005A, 0x0307),
    (0x017C, 0x007A, 0x0307),
    (0x017D, 0x005A, 0x030C),
    (0x017E, 0x007A, 0x030C),
    // Greek tonos forms.
    (0x0386, 0x0391, 0x0301),
    (0x0388, 0x0395, 0x0301),
    (0x0389, 0x0397, 0x0301),
    (0x038A, 0x0399, 0x0301),
    (0x038C, 0x039F, 0x0301),
    (0x038E, 0x03A5, 0x0301),
    (0x038F, 0x03A9, 0x0301),
    (0x03AC, 0x03B1, 0x0301),
    (0x03AD, 0x03B5, 0x0301),
    (0x03AE, 0x03B7, 0x0301),
    (0x03AF, 0x03B9, 0x0301),
    (0x03CC, 0x03BF, 0x0301),
    (0x03CD, 0x03C5, 0x0301),
    (0x03CE, 0x03C9, 0x0301),
    // Cyrillic.
    (0x0401, 0x0415, 0x0308),
    (0x0451, 0x0435, 0x0308),
    (0x0407, 0x0406, 0x0308),
    (0x0457, 0x0456, 0x0308),
    (0x0419, 0x0418, 0x0306),
    (0x0439, 0x0438, 0x0306),
    (0x040E, 0x0423, 0x0306),
    (0x045E, 0x0443, 0x0306),
];

/// `(composed, compatibility decomposition)` for the bounded compatibility
/// repertoire.
const COMPATIBILITY: &[(u16, &[u16])] = &[
    (0x00A0, &[0x0020]),
    (0x00A8, &[0x0020, 0x0308]),
    (0x00AA, &[0x0061]),
    (0x00AF, &[0x0020, 0x0304]),
    (0x00B2, &[0x0032]),
    (0x00B3, &[0x0033]),
    (0x00B4, &[0x0020, 0x0301]),
    (0x00B5, &[0x03BC]),
    (0x00B8, &[0x0020, 0x0327]),
    (0x00B9, &[0x0031]),
    (0x00BA, &[0x006F]),
    (0x00BC, &[0x0031, 0x2044, 0x0034]),
    (0x00BD, &[0x0031, 0x2044, 0x0032]),
    (0x00BE, &[0x0033, 0x2044, 0x0034]),
    (0x0132, &[0x0049, 0x004A]),
    (0x0133, &[0x0069, 0x006A]),
    (0x013F, &[0x004C, 0x00B7]),
    (0x0140, &[0x006C, 0x00B7]),
    (0x0149, &[0x02BC, 0x006E]),
    (0x017F, &[0x0073]),
    (0x01C4, &[0x0044, 0x017D]),
    (0x01C5, &[0x0044, 0x017E]),
    (0x01C6, &[0x0064, 0x017E]),
    (0x01C7, &[0x004C, 0x004A]),
    (0x01C8, &[0x004C, 0x006A]),
    (0x01C9, &[0x006C, 0x006A]),
    (0x01CA, &[0x004E, 0x004A]),
    (0x01CB, &[0x004E, 0x006A]),
    (0x01CC, &[0x006E, 0x006A]),
    (0x01F1, &[0x0044, 0x005A]),
    (0x01F2, &[0x0044, 0x007A]),
    (0x01F3, &[0x0064, 0x007A]),
    (0x2122, &[0x0054, 0x004D]),
    (0xFB00, &[0x0066, 0x0066]),
    (0xFB01, &[0x0066, 0x0069]),
    (0xFB02, &[0x0066, 0x006C]),
    (0xFB03, &[0x0066, 0x0066, 0x0069]),
    (0xFB04, &[0x0066, 0x0066, 0x006C]),
];

/// The canonical combining class of a mark in the modelled repertoire.
pub(crate) fn combining_class(unit: u16) -> u8 {
    match unit {
        0x0323..=0x0325 => 220, // dot below, diaeresis below, ring below
        0x0326..=0x0328 => 202, // cedilla, ogonek, comma below
        0x0300..=0x0314 => 230,
        0x0334..=0x0338 => 1,
        0x05B0..=0x05BD => 10,
        _ => 0,
    }
}

/// Hangul syllable decomposition: the Unicode Standard's algorithmic
/// `LV`/`LVT` split.
fn decompose_hangul(unit: u16, output: &mut Vec<u16>) -> bool {
    const S_BASE: u16 = 0xAC00;
    const L_BASE: u16 = 0x1100;
    const V_BASE: u16 = 0x1161;
    const T_BASE: u16 = 0x11A7;
    const L_COUNT: u16 = 19;
    const V_COUNT: u16 = 21;
    const T_COUNT: u16 = 28;
    const N_COUNT: u16 = V_COUNT * T_COUNT;
    const S_COUNT: u16 = L_COUNT * N_COUNT;
    if !(S_BASE..S_BASE + S_COUNT).contains(&unit) {
        return false;
    }
    let index = unit - S_BASE;
    let lead = L_BASE + index / N_COUNT;
    let vowel = V_BASE + (index % N_COUNT) / T_COUNT;
    let tail = index % T_COUNT;
    output.push(lead);
    output.push(vowel);
    if tail != 0 {
        output.push(T_BASE + tail);
    }
    true
}

/// Recursively decompose one unit. Compatibility forms use the compatibility
/// table first; canonical forms decompose canonically.
fn decompose_unit(unit: u16, compatibility: bool, output: &mut Vec<u16>) {
    if decompose_hangul(unit, output) {
        return;
    }
    if compatibility
        && let Some((_, replacement)) = COMPATIBILITY.iter().find(|(composed, _)| *composed == unit)
    {
        for &replacement_unit in *replacement {
            decompose_unit(replacement_unit, compatibility, output);
        }
        return;
    }
    if let Some((_, base, mark)) = CANONICAL.iter().find(|(composed, _, _)| *composed == unit) {
        decompose_unit(*base, compatibility, output);
        output.push(*mark);
        return;
    }
    if compatibility && (0xFF01..=0xFF5E).contains(&unit) {
        output.push(unit - 0xFEE0);
        return;
    }
    if compatibility && unit == 0x3000 {
        output.push(0x0020);
        return;
    }
    output.push(unit);
}

/// Canonically order a sequence: stable insertion sort of each run of
/// non-starters by combining class.
fn canonical_order(units: &mut [u16]) {
    for index in 1..units.len() {
        let class = combining_class(units[index]);
        if class == 0 {
            continue;
        }
        let mut at = index;
        while at > 0 {
            let previous = combining_class(units[at - 1]);
            if previous == 0 || previous <= class {
                break;
            }
            units.swap(at - 1, at);
            at -= 1;
        }
    }
}

/// Decompose a string. `compatibility` selects NFKD instead of NFD.
pub(crate) fn decompose(units: &[u16], compatibility: bool) -> Vec<u16> {
    let mut output = Vec::with_capacity(units.len());
    for &unit in units {
        decompose_unit(unit, compatibility, &mut output);
    }
    canonical_order(&mut output);
    output
}

fn compose_pair(starter: u16, mark: u16) -> Option<u16> {
    if (0x1100..=0x1112).contains(&starter) && (0x1161..=0x1175).contains(&mark) {
        let lead = starter - 0x1100;
        let vowel = mark - 0x1161;
        return Some(0xAC00 + (lead * 21 + vowel) * 28);
    }
    if (0xAC00..=0xD7A3).contains(&starter) && (0x11A7..=0x11C2).contains(&mark) {
        let index = starter - 0xAC00;
        if index.is_multiple_of(28) {
            return Some(starter + (mark - 0x11A7));
        }
    }
    CANONICAL
        .iter()
        .find(|(_, base, combining)| *base == starter && *combining == mark)
        .map(|(composed, _, _)| *composed)
}

/// Canonically compose a decomposed string.
pub(crate) fn compose(units: &[u16]) -> Vec<u16> {
    let mut output: Vec<u16> = Vec::with_capacity(units.len());
    let mut starter_index: Option<usize> = None;
    let mut last_class: u8 = 0;
    for &unit in units {
        let class = combining_class(unit);
        if let Some(index) = starter_index {
            let starter = output[index];
            let blocked = last_class != 0 && last_class >= class;
            if !blocked && let Some(composed) = compose_pair(starter, unit) {
                output[index] = composed;
                continue;
            }
            if class == 0 {
                starter_index = Some(output.len());
            }
        } else if class == 0 {
            starter_index = Some(output.len());
        }
        if class == 0 {
            last_class = 0;
        } else {
            last_class = class;
        }
        output.push(unit);
    }
    output
}

/// `NormalizationC`, `D`, `KC` or `KD` of a string. `None` for any other
/// form number, the documented `ERROR_INVALID_PARAMETER`.
pub(crate) fn normalize(units: &[u16], form: i32) -> Option<Vec<u16>> {
    match form {
        NORMALIZATION_C => Some(compose(&decompose(units, false))),
        NORMALIZATION_D => Some(decompose(units, false)),
        NORMALIZATION_KC => Some(compose(&decompose(units, true))),
        NORMALIZATION_KD => Some(decompose(units, true)),
        _ => None,
    }
}

/// Whether a string is already in the requested form.
pub(crate) fn is_normalized(units: &[u16], form: i32) -> Option<bool> {
    Some(normalize(units, form)? == units)
}

/// The first lone surrogate in a UTF-16 buffer, as the documented negative
/// error position of `NormalizeString`.
pub(crate) fn first_invalid_unit(units: &[u16]) -> Option<usize> {
    let mut index = 0;
    while index < units.len() {
        let unit = units[index];
        if (0xD800..=0xDBFF).contains(&unit) {
            match units.get(index + 1) {
                Some(low) if (0xDC00..=0xDFFF).contains(low) => {
                    index += 2;
                    continue;
                }
                _ => return Some(index),
            }
        }
        if (0xDC00..=0xDFFF).contains(&unit) {
            return Some(index);
        }
        index += 1;
    }
    None
}

const PUNY_BASE: u64 = 36;
const PUNY_TMIN: u64 = 1;
const PUNY_TMAX: u64 = 26;
const PUNY_SKEW: u64 = 38;
const PUNY_DAMP: u64 = 700;
const PUNY_INITIAL_BIAS: u64 = 72;
const PUNY_INITIAL_N: u64 = 128;

fn adapt(mut delta: u64, points: u64, first: bool) -> u64 {
    delta /= if first { PUNY_DAMP } else { 2 };
    delta += delta / points;
    let mut k = 0;
    while delta > ((PUNY_BASE - PUNY_TMIN) * PUNY_TMAX) / 2 {
        delta /= PUNY_BASE - PUNY_TMIN;
        k += PUNY_BASE - PUNY_TMIN;
    }
    k + ((PUNY_BASE - PUNY_TMIN + 1) * delta) / (delta + PUNY_SKEW)
}

fn encode_digit(value: u64) -> char {
    if value < 26 {
        char::from(b'a' + value as u8)
    } else {
        char::from(b'0' + (value - 26) as u8)
    }
}

fn decode_digit(character: char) -> Option<u64> {
    match character {
        'a'..='z' => Some(u64::from(character as u32 - 'a' as u32)),
        'A'..='Z' => Some(u64::from(character as u32 - 'A' as u32)),
        '0'..='9' => Some(u64::from(character as u32 - '0' as u32) + 26),
        _ => None,
    }
}

/// RFC 3492 Punycode encoding of a sequence of Unicode scalar values.
pub(crate) fn punycode_encode(input: &[u32]) -> Result<String, u32> {
    let mut output = String::new();
    for &scalar in input {
        if scalar < PUNY_INITIAL_N as u32 {
            output.push(char::from_u32(scalar).ok_or(ERROR_INVALID_NAME)?);
        }
    }
    let basic = output.chars().count() as u64;
    let mut handled = basic;
    if basic > 0 {
        output.push('-');
    }
    let mut n = PUNY_INITIAL_N;
    let mut delta = 0u64;
    let mut bias = PUNY_INITIAL_BIAS;
    while handled < input.len() as u64 {
        let next = input
            .iter()
            .copied()
            .filter(|&scalar| u64::from(scalar) >= n)
            .min()
            .ok_or(ERROR_INVALID_NAME)? as u64;
        delta = delta
            .checked_add(
                (next - n)
                    .checked_mul(handled + 1)
                    .ok_or(ERROR_INVALID_NAME)?,
            )
            .ok_or(ERROR_INVALID_NAME)?;
        n = next;
        for &scalar in input {
            let scalar = u64::from(scalar);
            if scalar < n {
                delta = delta.checked_add(1).ok_or(ERROR_INVALID_NAME)?;
            }
            if scalar == n {
                let mut q = delta;
                let mut k = PUNY_BASE;
                loop {
                    let t = if k <= bias {
                        PUNY_TMIN
                    } else if k >= bias + PUNY_TMAX {
                        PUNY_TMAX
                    } else {
                        k - bias
                    };
                    if q < t {
                        break;
                    }
                    let digit = t + (q - t) % (PUNY_BASE - t);
                    output.push(encode_digit(digit));
                    q = (q - t) / (PUNY_BASE - t);
                    k += PUNY_BASE;
                }
                output.push(encode_digit(q));
                bias = adapt(delta, handled + 1, handled == basic);
                delta = 0;
                handled += 1;
            }
        }
        delta = delta.checked_add(1).ok_or(ERROR_INVALID_NAME)?;
        n += 1;
    }
    Ok(output)
}

/// RFC 3492 Punycode decoding of the text after the `xn--` prefix.
pub(crate) fn punycode_decode(input: &str) -> Result<Vec<u32>, u32> {
    let (basic, encoded) = match input.rfind('-') {
        Some(index) => (&input[..index], &input[index + 1..]),
        None => ("", input),
    };
    let mut output: Vec<u32> = Vec::new();
    for character in basic.chars() {
        if !character.is_ascii() {
            return Err(ERROR_INVALID_NAME);
        }
        output.push(character as u32);
    }
    let mut n = PUNY_INITIAL_N;
    let mut i = 0u64;
    let mut bias = PUNY_INITIAL_BIAS;
    let mut characters = encoded.chars().peekable();
    while characters.peek().is_some() {
        let old_i = i;
        let mut weight = 1u64;
        let mut k = PUNY_BASE;
        loop {
            let character = characters.next().ok_or(ERROR_INVALID_NAME)?;
            let digit = decode_digit(character).ok_or(ERROR_INVALID_NAME)?;
            i = i
                .checked_add(digit.checked_mul(weight).ok_or(ERROR_INVALID_NAME)?)
                .ok_or(ERROR_INVALID_NAME)?;
            let t = if k <= bias {
                PUNY_TMIN
            } else if k >= bias + PUNY_TMAX {
                PUNY_TMAX
            } else {
                k - bias
            };
            if digit < t {
                break;
            }
            weight = weight
                .checked_mul(PUNY_BASE - t)
                .ok_or(ERROR_INVALID_NAME)?;
            k += PUNY_BASE;
        }
        let length = output.len() as u64 + 1;
        bias = adapt(i - old_i, length, old_i == 0);
        n = n.checked_add(i / length).ok_or(ERROR_INVALID_NAME)?;
        i %= length;
        let scalar = u32::try_from(n).map_err(|_| ERROR_INVALID_NAME)?;
        if char::from_u32(scalar).is_none() {
            return Err(ERROR_INVALID_NAME);
        }
        output.insert(i as usize, scalar);
        i += 1;
    }
    Ok(output)
}

fn idn_separator(character: char) -> bool {
    matches!(character, '.' | '\u{3002}' | '\u{ff0e}' | '\u{ff61}')
}

fn std3_label(label: &str) -> bool {
    label
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

/// `IdnToAscii`: each label is either ASCII (lower-cased) or Punycode
/// encoded with the `xn--` prefix. The result uses `.` separators.
pub(crate) fn idn_to_ascii(units: &[u16], flags: u32) -> Result<String, u32> {
    let text = String::from_utf16(units).map_err(|_| ERROR_INVALID_NAME)?;
    let std3 = flags & 0x0000_0002 != 0;
    let mut labels = Vec::new();
    let mut current = String::new();
    for character in text.chars() {
        if idn_separator(character) {
            labels.push(current);
            current = String::new();
        } else {
            current.push(character);
        }
    }
    labels.push(current);
    let trailing_dot = text.chars().last().is_some_and(idn_separator);
    let mut output = Vec::new();
    for (index, label) in labels.iter().enumerate() {
        if label.is_empty() {
            if index + 1 == labels.len() && trailing_dot {
                continue;
            }
            return Err(ERROR_INVALID_NAME);
        }
        let ascii = if label.is_ascii() {
            let ascii = label.to_ascii_lowercase();
            if ascii
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("xn--"))
            {
                let decoded = punycode_decode(&ascii[4..])?;
                if decoded.is_empty() || decoded.iter().all(|scalar| *scalar < 0x80) {
                    return Err(ERROR_INVALID_NAME);
                }
            }
            ascii
        } else {
            let scalars: Vec<u32> = label.chars().map(|character| character as u32).collect();
            format!("xn--{}", punycode_encode(&scalars)?)
        };
        if ascii.len() > 63 || (std3 && !std3_label(&ascii)) {
            return Err(ERROR_INVALID_NAME);
        }
        output.push(ascii);
    }
    let joined = output.join(".");
    let joined = if trailing_dot {
        format!("{joined}.")
    } else {
        joined
    };
    if joined.len() > 255 {
        return Err(ERROR_INVALID_NAME);
    }
    Ok(joined)
}

/// `IdnToUnicode`: decode `xn--` labels, leaving other labels unchanged.
/// The input must be ASCII; `IDN_USE_STD3_ASCII_RULES` also applies the STD3
/// label rules to the encoded labels.
pub(crate) fn idn_to_unicode(units: &[u16], flags: u32) -> Result<Vec<u16>, u32> {
    let text = String::from_utf16(units).map_err(|_| ERROR_INVALID_NAME)?;
    let std3 = flags & 0x0000_0002 != 0;
    let mut labels = Vec::new();
    let mut current = String::new();
    for character in text.chars() {
        if idn_separator(character) {
            labels.push(current);
            current = String::new();
        } else {
            current.push(character);
        }
    }
    labels.push(current);
    let trailing_dot = text.chars().last().is_some_and(idn_separator);
    let mut output = Vec::new();
    for (index, label) in labels.iter().enumerate() {
        if label.is_empty() {
            if index + 1 == labels.len() && trailing_dot {
                continue;
            }
            return Err(ERROR_INVALID_NAME);
        }
        if !label.is_ascii() {
            return Err(ERROR_INVALID_NAME);
        }
        if std3 && !std3_label(label) {
            return Err(ERROR_INVALID_NAME);
        }
        if label
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("xn--"))
        {
            let scalars = punycode_decode(&label[4..])?;
            if scalars.iter().all(|scalar| *scalar < 0x80) {
                return Err(ERROR_INVALID_NAME);
            }
            for scalar in scalars {
                let character = char::from_u32(scalar).ok_or(ERROR_INVALID_NAME)?;
                let mut buffer = [0u16; 2];
                output.extend_from_slice(character.encode_utf16(&mut buffer));
            }
        } else {
            output.extend(label.encode_utf16());
        }
        if index + 1 < labels.len() {
            output.push(u16::from(b'.'));
        }
    }
    if trailing_dot {
        output.push(u16::from(b'.'));
    }
    Ok(output)
}

/// Validate a normalization form number independently of the data.
pub(crate) fn form_valid(form: i32) -> bool {
    matches!(
        form,
        NORMALIZATION_C | NORMALIZATION_D | NORMALIZATION_KC | NORMALIZATION_KD
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    fn string(units: &[u16]) -> String {
        String::from_utf16(units).unwrap()
    }

    #[test]
    fn nfd_and_nfc_round_trip_latin() {
        let precomposed = units("é");
        let decomposed = units("e\u{301}");
        assert_eq!(decompose(&precomposed, false), decomposed);
        assert_eq!(compose(&decomposed), precomposed);
        assert!(is_normalized(&precomposed, NORMALIZATION_C).unwrap());
        assert!(!is_normalized(&precomposed, NORMALIZATION_D).unwrap());
        assert!(is_normalized(&decomposed, NORMALIZATION_D).unwrap());
    }

    #[test]
    fn compatibility_decomposition_expands_ligatures_and_fractions() {
        assert_eq!(string(&decompose(&units("ﬁ"), true)), "fi");
        assert_eq!(string(&decompose(&units("½"), true)), "1⁄2");
        assert_eq!(
            string(&normalize(&units("ﬁ"), NORMALIZATION_KC).unwrap()),
            "fi"
        );
        assert_eq!(string(&decompose(&units("Ａ"), true)), "A");
    }

    #[test]
    fn hangul_decomposes_and_composes_algorithmically() {
        let syllable = units("한");
        let jamo: Vec<u16> = vec![0x1112, 0x1161, 0x11AB];
        assert_eq!(decompose(&syllable, false), jamo);
        assert_eq!(compose(&jamo), syllable);
    }

    #[test]
    fn canonical_ordering_sorts_marks_by_class() {
        let input: Vec<u16> = vec![0x0061, 0x0301, 0x0327];
        let ordered = decompose(&input, false);
        assert_eq!(ordered, vec![0x0061, 0x0327, 0x0301]);
    }

    #[test]
    fn punycode_matches_the_rfc_vectors() {
        let encode = |text: &str| {
            let scalars: Vec<u32> = text.chars().map(|c| c as u32).collect();
            punycode_encode(&scalars).unwrap()
        };
        assert_eq!(encode("bücher"), "bcher-kva");
        assert_eq!(encode("münchen"), "mnchen-3ya");
        assert_eq!(
            punycode_decode("bcher-kva").unwrap(),
            units("bücher")
                .iter()
                .map(|u| u32::from(*u))
                .collect::<Vec<_>>()
        );
        assert_eq!(encode("例え"), "r8jz45g");
        assert_eq!(punycode_decode("r8jz45g").unwrap(), vec![0x4F8B, 0x3048]);
    }

    #[test]
    fn idn_labels_convert_both_ways() {
        let ascii = idn_to_ascii(&units("bücher.example"), 0).unwrap();
        assert_eq!(ascii, "xn--bcher-kva.example");
        assert_eq!(
            string(&idn_to_unicode(&units(&ascii), 0).unwrap()),
            "bücher.example"
        );
        assert!(idn_to_ascii(&units("xn--"), 0).is_err());
        assert!(idn_to_unicode(&units("xn--a-"), 0).is_err());
    }
}
