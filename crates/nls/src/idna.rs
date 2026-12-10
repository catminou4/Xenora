// SPDX-License-Identifier: GPL-3.0-or-later
//! RFC 3492 Bootstring codec and bounded DNS label preparation.
//!
//! The guest API combines lowercase/NFKC mapping with IDNA2008 label rules.
//! The stdlib UCD lacks Script and Joining_Type properties; contextual checks
//! accept only cases whose required properties can be established locally.

use crate::normalization::{Form, normalize, normalize_nameprep};
use crate::{NlsError, ucd};

pub const IDN_ALLOW_UNASSIGNED: u32 = 1;
pub const IDN_USE_STD3_ASCII_RULES: u32 = 2;
const MAX_CODEC_BYTES: usize = 4096;
const PREFIX: &str = "xn--";

fn add(a: u32, b: u32) -> Result<u32, NlsError> {
    a.checked_add(b).ok_or(NlsError::Overflow)
}

fn mul(a: u32, b: u32) -> Result<u32, NlsError> {
    a.checked_mul(b).ok_or(NlsError::Overflow)
}

fn threshold(position: u32, bias: u32) -> u32 {
    position.saturating_sub(bias).clamp(1, 26)
}

fn adjust_bias(delta: u32, points: u32, initial: bool) -> Result<u32, NlsError> {
    let mut scaled = delta / if initial { 700 } else { 2 };
    scaled = add(scaled, scaled / points)?;
    let mut offset = 0;
    while scaled > 455 {
        scaled /= 35;
        offset += 36;
    }
    Ok(offset + 36 * scaled / (scaled + 38))
}

fn digit(value: u32) -> char {
    char::from(if value < 26 {
        b'a' + value as u8
    } else {
        b'0' + (value - 26) as u8
    })
}

fn digit_value(byte: u8) -> Result<u32, NlsError> {
    match byte {
        b'a'..=b'z' => Ok(u32::from(byte - b'a')),
        b'A'..=b'Z' => Ok(u32::from(byte - b'A')),
        b'0'..=b'9' => Ok(u32::from(byte - b'0') + 26),
        _ => Err(NlsError::InvalidName),
    }
}

/// Encodes a plain Unicode string as Punycode, without the A-label prefix.
/// ASCII basic code points retain their case.
pub fn punycode_encode(input: &str) -> Result<String, NlsError> {
    if input.len() > MAX_CODEC_BYTES {
        return Err(NlsError::InvalidName);
    }
    let points: Vec<u32> = input.chars().map(u32::from).collect();
    let mut result: String = input.chars().filter(char::is_ascii).collect();
    let basic = result.len() as u32;
    if basic > 0 {
        result.push('-');
    }
    let mut handled = basic;
    let mut n = 128;
    let mut delta = 0;
    let mut bias = 72;
    while handled < points.len() as u32 {
        let next = *points
            .iter()
            .filter(|&&point| point >= n)
            .min()
            .ok_or(NlsError::InvalidName)?;
        delta = add(delta, mul(next - n, handled + 1)?)?;
        n = next;
        for &point in &points {
            if point < n {
                delta = add(delta, 1)?;
            }
            if point == n {
                let mut value = delta;
                let mut position = 36;
                loop {
                    let limit = threshold(position, bias);
                    if value < limit {
                        break;
                    }
                    let radix = 36 - limit;
                    result.push(digit(limit + (value - limit) % radix));
                    value = (value - limit) / radix;
                    position = add(position, 36)?;
                }
                result.push(digit(value));
                bias = adjust_bias(delta, handled + 1, handled == basic)?;
                delta = 0;
                handled += 1;
            }
        }
        delta = add(delta, 1)?;
        n = add(n, 1)?;
    }
    Ok(result)
}

/// Decodes an RFC 3492 payload, checking the canonical digit sequence.
pub fn punycode_decode(input: &str) -> Result<String, NlsError> {
    if !input.is_ascii() || input.len() > MAX_CODEC_BYTES {
        return Err(NlsError::InvalidName);
    }
    let (basic, suffix) = input.rsplit_once('-').unwrap_or(("", input));
    let mut points: Vec<char> = basic.chars().collect();
    let mut digits = suffix.bytes();
    let mut index = 0;
    let mut bias = 72;
    let mut n = 128;
    while digits.len() != 0 {
        let previous = index;
        let mut weight = 1;
        let mut position = 36;
        loop {
            let value = digit_value(digits.next().ok_or(NlsError::InvalidName)?)?;
            index = add(index, mul(value, weight)?)?;
            let limit = threshold(position, bias);
            if value < limit {
                break;
            }
            weight = mul(weight, 36 - limit)?;
            position = add(position, 36)?;
        }
        let count = points.len() as u32 + 1;
        bias = adjust_bias(index - previous, count, previous == 0)?;
        n = add(n, index / count)?;
        index %= count;
        points.insert(
            index as usize,
            char::from_u32(n).ok_or(NlsError::InvalidName)?,
        );
        index += 1;
    }
    let text: String = points.into_iter().collect();
    let encoded = punycode_encode(&text)?;
    if !encoded.eq_ignore_ascii_case(input) {
        return Err(NlsError::InvalidName);
    }
    Ok(text)
}

fn dns_mapping(input: &str) -> Result<String, NlsError> {
    if input.len() > MAX_CODEC_BYTES {
        return Err(NlsError::InvalidName);
    }
    let dots = input.replace(['\u{3002}', '\u{ff0e}', '\u{ff61}'], ".");
    normalize(&ucd::lowercase(&normalize(&dots, Form::Nfkc)?), Form::Nfkc)
}

fn noncharacter(c: char) -> bool {
    matches!(c, '\u{fdd0}'..='\u{fdef}') || u32::from(c) & 0xffff >= 0xfffe
}

// Default-ignorable marks and obsolete Hangul Jamo are not DNS letters.
fn excluded(c: char) -> bool {
    matches!(c,
        '\u{034f}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}' |
        '\u{180b}'..='\u{180f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' |
        '\u{2060}'..='\u{206f}' | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}' | '\u{e0000}'..='\u{e0fff}' |
        '\u{1100}'..='\u{11ff}' | '\u{a960}'..='\u{a97f}' | '\u{d7b0}'..='\u{d7ff}' |
        '\u{20d0}'..='\u{20ff}' | '\u{1d100}'..='\u{1d1ff}' | '\u{1d200}'..='\u{1d24f}' |
        '\u{0640}' | '\u{07fa}' | '\u{302e}'..='\u{302f}' | '\u{3031}'..='\u{3035}' | '\u{303b}'
    )
}

fn greek(c: char) -> bool {
    matches!(c, '\u{0370}'..='\u{03ff}' | '\u{1f00}'..='\u{1fff}')
        && ucd::category(c).starts_with('L')
}

fn hebrew(c: char) -> bool {
    matches!(c, '\u{05d0}'..='\u{05ea}' | '\u{05ef}'..='\u{05f2}')
}

fn japanese(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{20000}'..='\u{323af}')
        && ucd::category(c).starts_with('L')
}

fn valid_context(label: &[char], index: usize) -> bool {
    let previous = index.checked_sub(1).and_then(|i| label.get(i)).copied();
    let next = label.get(index + 1).copied();
    match label[index] {
        '\u{00b7}' => previous == Some('l') && next == Some('l'),
        '\u{0375}' => next.is_some_and(greek),
        '\u{05f3}' | '\u{05f4}' => previous.is_some_and(hebrew),
        '\u{200c}' | '\u{200d}' => previous.is_some_and(|c| ucd::combining(c) == 9),
        '\u{30fb}' => label.iter().copied().any(japanese),
        '\u{0660}'..='\u{0669}' => !label.iter().any(|c| matches!(c, '\u{06f0}'..='\u{06f9}')),
        '\u{06f0}'..='\u{06f9}' => !label.iter().any(|c| matches!(c, '\u{0660}'..='\u{0669}')),
        _ => false,
    }
}

fn valid_label(label: &str, flags: u32) -> bool {
    let chars: Vec<char> = label.chars().collect();
    if chars.is_empty() || chars.len() > 63 || ucd::category(chars[0]).starts_with('M') {
        return false;
    }
    if label.starts_with('-') || label.ends_with('-') || chars.get(2..4) == Some(&['-', '-']) {
        return false;
    }
    for (index, &c) in chars.iter().enumerate() {
        if c.is_ascii() {
            if c.is_ascii_alphanumeric() || c == '-' {
                continue;
            }
            // Windows permits printable non-STD3 ASCII when STD3 is disabled.
            if flags & IDN_USE_STD3_ASCII_RULES == 0 && c.is_ascii_graphic() && c != '.' {
                continue;
            }
            return false;
        }
        if excluded(c) || noncharacter(c) {
            return false;
        }
        if matches!(c, '\u{00b7}' | '\u{0375}' | '\u{05f3}' | '\u{05f4}' | '\u{200c}' | '\u{200d}' | '\u{30fb}' | '\u{0660}'..='\u{0669}' | '\u{06f0}'..='\u{06f9}')
        {
            if !valid_context(&chars, index) {
                return false;
            }
            continue;
        }
        if matches!(
            c,
            '\u{00df}' | '\u{03c2}' | '\u{06fd}' | '\u{06fe}' | '\u{0f0b}' | '\u{3007}'
        ) {
            continue;
        }
        match ucd::category(c) {
            "Ll" | "Lu" | "Lo" | "Lm" | "Nd" | "Mn" | "Mc" => {
                // RFC 5892 section 2.2 excludes characters unstable under
                // NFKC and case folding; the explicit exceptions above prevail.
                let mut encoded = [0; 4];
                let scalar: &str = c.encode_utf8(&mut encoded);
                if !normalize(scalar, Form::Nfkc)
                    .and_then(|value| normalize(&ucd::casefold(&value), Form::Nfkc))
                    .is_ok_and(|value| value == scalar)
                {
                    return false;
                }
            }
            "Cn" if flags & IDN_ALLOW_UNASSIGNED != 0 => (),
            _ => return false,
        }
    }
    true
}

// RFC 5893 applies the six conditions to every label of a bidi domain.
fn valid_bidi(label: &str) -> bool {
    let mut classes = label.chars().map(ucd::bidi);
    let first = classes.next().unwrap_or("");
    let rtl = matches!(first, "R" | "AL");
    if !rtl && first != "L" {
        return false;
    }
    let mut last = first;
    let mut en = false;
    let mut an = false;
    for class in classes {
        let allowed = if rtl {
            matches!(
                class,
                "R" | "AL" | "AN" | "EN" | "ES" | "CS" | "ET" | "ON" | "BN" | "NSM"
            )
        } else {
            matches!(class, "L" | "EN" | "ES" | "CS" | "ET" | "ON" | "BN" | "NSM")
        };
        if !allowed {
            return false;
        }
        en |= class == "EN";
        an |= class == "AN";
        if class != "NSM" {
            last = class;
        }
    }
    if rtl {
        matches!(last, "R" | "AL" | "EN" | "AN") && !(en && an)
    } else {
        matches!(last, "L" | "EN")
    }
}

fn ascii_label(label: &str) -> Result<String, NlsError> {
    if label.is_ascii() {
        Ok(label.to_owned())
    } else {
        Ok(format!("{PREFIX}{}", punycode_encode(label)?))
    }
}

fn prepare_domain(input: &str, flags: u32, ascii_only: bool) -> Result<(String, String), NlsError> {
    if flags & !(IDN_ALLOW_UNASSIGNED | IDN_USE_STD3_ASCII_RULES) != 0 {
        return Err(NlsError::InvalidFlags);
    }
    if ascii_only && !input.is_ascii() {
        return Err(NlsError::InvalidName);
    }
    let mapped = dns_mapping(input)?;
    let trailing_root = mapped.ends_with('.');
    let name = mapped.strip_suffix('.').unwrap_or(&mapped);
    let mut unicode = Vec::new();
    let mut ascii = Vec::new();
    // DNS wire encoding uses one length byte per label plus the root byte.
    let mut wire_length = 1;
    for label in name.split('.') {
        let decoded = if let Some(payload) = label.strip_prefix(PREFIX) {
            let decoded = punycode_decode(payload).map_err(|_| NlsError::InvalidName)?;
            if decoded.is_ascii()
                || dns_mapping(&decoded)? != decoded
                || ascii_label(&decoded)? != label
            {
                return Err(NlsError::InvalidName);
            }
            decoded
        } else {
            label.to_owned()
        };
        if !valid_label(&decoded, flags) {
            return Err(NlsError::InvalidName);
        }
        let encoded = ascii_label(&decoded)?;
        if encoded.len() > 63 {
            return Err(NlsError::InvalidName);
        }
        wire_length += encoded.len() + 1;
        if wire_length > 255 {
            return Err(NlsError::InvalidName);
        }
        unicode.push(decoded);
        ascii.push(encoded);
    }
    if unicode.iter().any(|label| {
        label
            .chars()
            .map(ucd::bidi)
            .any(|class| matches!(class, "R" | "AL" | "AN"))
    }) && !unicode.iter().all(|label| valid_bidi(label))
    {
        return Err(NlsError::InvalidName);
    }
    let mut unicode = unicode.join(".");
    let mut ascii = ascii.join(".");
    if trailing_root {
        unicode.push('.');
        ascii.push('.');
    }
    Ok((ascii, unicode))
}

pub fn to_ascii(input: &str, flags: u32) -> Result<String, NlsError> {
    prepare_domain(input, flags, false).map(|(ascii, _)| ascii)
}

pub fn to_unicode(input: &str, flags: u32) -> Result<String, NlsError> {
    prepare_domain(input, flags, true).map(|(_, unicode)| unicode)
}

// Nameprep is the legacy RFC 3491 profile; it deliberately has different
// mappings and bidi rules from the IDNA2008 DNS preparation used above.
fn nameprep_label(input: &str, flags: u32) -> Result<String, NlsError> {
    let mut mapped = String::new();
    for c in input.chars() {
        ucd::append_mapping(&mut mapped, c, ucd::nameprep_mapping(c));
    }
    let label = normalize_nameprep(&mapped)?;
    if label.is_empty() || label.chars().count() > 63 {
        return Err(NlsError::InvalidName);
    }
    let mut properties = 0;
    for c in label.chars() {
        let kind = ucd::nameprep_flags(c);
        if kind & ucd::NAMEPREP_PROHIBITED != 0
            || (kind & ucd::NAMEPREP_UNASSIGNED != 0 && flags & IDN_ALLOW_UNASSIGNED == 0)
            || (c.is_ascii() && (!c.is_ascii_graphic() || c == '.'))
        {
            return Err(NlsError::InvalidName);
        }
        if flags & IDN_USE_STD3_ASCII_RULES != 0
            && c.is_ascii()
            && !c.is_ascii_alphanumeric()
            && c != '-'
        {
            return Err(NlsError::InvalidName);
        }
        properties |= kind;
    }
    if flags & IDN_USE_STD3_ASCII_RULES != 0 && (label.starts_with('-') || label.ends_with('-')) {
        return Err(NlsError::InvalidName);
    }
    if properties & ucd::NAMEPREP_RANDAL != 0 {
        // RFC 3454 section 6: RandAL and L are mutually exclusive, and
        // both ends of a RandAL string must themselves be RandAL.
        let mut chars = label.chars();
        let first = chars.next().ok_or(NlsError::InvalidName)?;
        let last = chars.last().unwrap_or(first);
        if properties & ucd::NAMEPREP_L != 0
            || ucd::nameprep_flags(first) & ucd::NAMEPREP_RANDAL == 0
            || ucd::nameprep_flags(last) & ucd::NAMEPREP_RANDAL == 0
        {
            return Err(NlsError::InvalidName);
        }
    }
    Ok(label)
}

/// Prepares DNS labels according to RFC 3491 (Unicode 3.2) without encoding
/// or decoding ACE labels, with the Win32 STD3 and unassigned options.
pub fn to_nameprep_unicode(input: &str, flags: u32) -> Result<String, NlsError> {
    if flags & !(IDN_ALLOW_UNASSIGNED | IDN_USE_STD3_ASCII_RULES) != 0 {
        return Err(NlsError::InvalidFlags);
    }
    if input.len() > MAX_CODEC_BYTES {
        return Err(NlsError::InvalidName);
    }
    let dots = input.replace(['\u{3002}', '\u{ff0e}', '\u{ff61}'], ".");
    let trailing_root = dots.ends_with('.');
    let name = dots.strip_suffix('.').unwrap_or(&dots);
    let mut labels = Vec::new();
    let mut wire_length = 1;
    for input in name.split('.') {
        let label = nameprep_label(input, flags)?;
        // Check its DNS length without substituting the resulting ACE label.
        let len = ascii_label(&label)?.len();
        if len > 63 {
            return Err(NlsError::InvalidName);
        }
        wire_length += len + 1;
        if wire_length > 255 {
            return Err(NlsError::InvalidName);
        }
        labels.push(label);
    }
    let mut name = labels.join(".");
    if trailing_root {
        name.push('.');
    }
    Ok(name)
}
