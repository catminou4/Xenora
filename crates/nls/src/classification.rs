// SPDX-License-Identifier: GPL-3.0-or-later
//! Unicode-backed approximation of the public Win32 character-type flags.
//! The Windows character-type database is not available for comparison.
use crate::{NlsError, ucd};

fn alpha(c: char) -> bool {
    ucd::category(c).starts_with('L') || ucd::category(c) == "Nl"
}

fn ctype1(c: char) -> u16 {
    let cat = ucd::category(c);
    let mut result = 0;
    for (condition, flag) in [
        (ucd::is_upper(c), 0x0001),
        (ucd::is_lower(c), 0x0002),
        (cat == "Nd", 0x0004),
        (ucd::is_space(c), 0x0008),
        (cat.starts_with('P') || c.is_ascii_punctuation(), 0x0010),
        (cat == "Cc", 0x0020),
        (cat == "Zs" || c == '\t', 0x0040),
        (
            c.is_ascii_hexdigit()
                || matches!(c, '\u{ff10}'..='\u{ff19}'|'\u{ff21}'..='\u{ff26}'|'\u{ff41}'..='\u{ff46}'),
            0x0080,
        ),
        (alpha(c), 0x0100),
    ] {
        if condition {
            result |= flag;
        }
    }
    if result == 0 && cat != "Cn" {
        result = 0x0200;
    }
    result
}

fn ctype2(c: char) -> u16 {
    match ucd::bidi(c) {
        "L" => 1,
        "R" | "AL" => 2,
        "EN" => 3,
        "ES" => 4,
        "ET" => 5,
        "AN" => 6,
        "CS" => 7,
        "B" => 8,
        "S" => 9,
        "WS" => 10,
        "ON" => 11,
        _ => 0,
    }
}

fn ctype3(c: char) -> u16 {
    let cat = ucd::category(c);
    let cp = c as u32;
    let assigned = cat != "Cn";
    let ideograph = assigned
        && matches!(cp, 0x3400..=0x4dbf | 0x4e00..=0x9fff
        | 0xf900..=0xfaff | 0x20000..=0x323af | 0x17000..=0x18dff);
    let hiragana = assigned && matches!(cp, 0x3041..=0x309f | 0x1b001 | 0x1b11f..=0x1b122);
    let katakana = assigned
        && matches!(cp, 0x30a1..=0x30ff | 0x31f0..=0x31ff
        | 0xff66..=0xff9f | 0x1b000 | 0x1b120..=0x1b167);
    let mut result = 0;
    for (condition, flag) in [
        (cat == "Mn" || cat == "Me", 0x0001),
        (ucd::combining(c) != 0 || cat == "Sk", 0x0002),
        (cat == "Mc", 0x0004),
        (cat.starts_with('S'), 0x0008),
        (katakana, 0x0010),
        (hiragana, 0x0020),
        (ucd::width(c) == "H", 0x0040),
        (assigned && matches!(ucd::width(c), "F" | "W"), 0x0080),
        (ideograph, 0x0100),
        (c == '\u{0640}', 0x0200),
        (
            matches!(
                c,
                '\'' | '’' | '-' | '\u{2010}' | '=' | 'ª' | 'º' | '\u{0640}'
            ),
            0x0400,
        ),
        (alpha(c), 0x8000),
    ] {
        if condition {
            result |= flag;
        }
    }
    result
}

/// Return one result per UTF-16 code unit, with the scalar class repeated
/// across valid supplementary pairs. Ctype 3 also marks which UTF-16 code
/// unit is the high and low surrogate.
pub fn classify(input: &str, ty: u32) -> Result<Vec<u16>, NlsError> {
    let classifier = match ty {
        1 => ctype1,
        2 => ctype2,
        3 => ctype3,
        _ => return Err(NlsError::InvalidParameter),
    };
    let mut out = Vec::new();
    for c in input.chars() {
        let flags = classifier(c);
        if c.len_utf16() == 2 {
            if ty == 3 {
                out.extend([flags | 0x0800, flags | 0x1000]);
            } else {
                out.extend([flags, flags]);
            }
        } else {
            out.push(flags);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defined_fallback_does_not_override_existing_type() {
        assert_eq!(
            classify("Aé\u{a0}€\u{378}", 1).unwrap(),
            [
                0x0181, // upper, alpha, hexadecimal
                0x0102, // lower, alpha
                0x0048, // space, blank
                0x0200, // defined, other
                0,      // unassigned
            ]
        );
    }

    #[test]
    fn supplementary_pair_marks_each_code_unit_and_lexical_examples() {
        let values = classify("😀", 3).unwrap();
        assert_eq!(values.len(), 2);
        assert_eq!(values[0] & 0x1800, 0x0800);
        assert_eq!(values[1] & 0x1800, 0x1000);
        for value in classify("ـ-ªº=", 3).unwrap() {
            assert_ne!(value & 0x0400, 0);
        }
        assert_eq!(classify("ـ", 3).unwrap()[0] & 0x0200, 0x0200);
    }
}
