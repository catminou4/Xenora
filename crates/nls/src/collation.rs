// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic multilevel collation, based on UCD properties, not Windows
//! binary sort tables or a complete Unicode Collation Algorithm tailoring.
use crate::{
    NlsError,
    normalization::{Form, normalize},
    ucd,
};
use std::cmp::Ordering;

pub const NORM_IGNORECASE: u32 = 1;
pub const NORM_IGNORENONSPACE: u32 = 2;
pub const NORM_IGNORESYMBOLS: u32 = 4;
pub const LINGUISTIC_IGNORECASE: u32 = 0x10;
pub const SORT_DIGITSASNUMBERS: u32 = 8;
pub const NORM_IGNOREKANATYPE: u32 = 0x10000;
pub const NORM_IGNOREWIDTH: u32 = 0x20000;
pub const LINGUISTIC_CASING: u32 = 0x08000000;
pub const LCMAP_LOWERCASE: u32 = 0x100;
pub const LCMAP_UPPERCASE: u32 = 0x200;
pub const LCMAP_TITLECASE: u32 = 0x300;
pub const LCMAP_SORTKEY: u32 = 0x400;
pub const LCMAP_BYTEREV: u32 = 0x800;
pub const LCMAP_HIRAGANA: u32 = 0x100000;
pub const LCMAP_KATAKANA: u32 = 0x200000;
pub const LCMAP_HALFWIDTH: u32 = 0x400000;
pub const LCMAP_FULLWIDTH: u32 = 0x800000;
pub const LCMAP_LINGUISTIC_CASING: u32 = 0x1000000;
pub const MAP_FOLDCZONE: u32 = 0x10;
pub const MAP_PRECOMPOSED: u32 = 0x20;
pub const MAP_COMPOSITE: u32 = 0x40;
pub const MAP_FOLDDIGITS: u32 = 0x80;
pub const MAP_EXPAND_LIGATURES: u32 = 0x2000;
const SORT_FLAGS: u32 = NORM_IGNORECASE
    | NORM_IGNORENONSPACE
    | NORM_IGNORESYMBOLS
    | LINGUISTIC_IGNORECASE
    | SORT_DIGITSASNUMBERS
    | NORM_IGNOREKANATYPE
    | NORM_IGNOREWIDTH
    | LINGUISTIC_CASING;

fn turkic(locale: &str, flags: u32) -> bool {
    (locale.eq_ignore_ascii_case("tr-TR") || locale.eq_ignore_ascii_case("tr"))
        && flags & (LINGUISTIC_CASING | LINGUISTIC_IGNORECASE | LCMAP_LINGUISTIC_CASING) != 0
}

fn casing(input: &str, flags: u32, locale: &str, mode: u32) -> String {
    let tr = turkic(locale, flags);
    let mut result = String::new();
    let mut word_start = true;
    for c in input.chars() {
        let upper = mode == LCMAP_UPPERCASE || (mode == LCMAP_TITLECASE && word_start);
        if tr && upper && c == 'i' {
            result.push('İ');
        } else if tr && upper && c == 'ı' {
            result.push('I');
        } else if tr && !upper && c == 'I' {
            result.push('ı');
        } else if tr && !upper && c == 'İ' {
            result.push('i');
        } else if mode == LCMAP_TITLECASE && word_start {
            ucd::title(c, &mut result);
        } else if upper {
            result.push_str(&ucd::uppercase(c.encode_utf8(&mut [0; 4])));
        } else {
            result.push_str(&ucd::lowercase(c.encode_utf8(&mut [0; 4])));
        }
        word_start = !matches!(ucd::category(c).as_bytes()[0], b'L' | b'N' | b'M');
    }
    result
}

fn width_fold(input: &str) -> String {
    let mut out = String::new();
    for c in input.chars() {
        ucd::append_mapping(&mut out, c, ucd::width_mapping(c));
    }
    out
}

fn kana(c: char, to_katakana: bool) -> char {
    let cp = c as u32;
    if to_katakana && matches!(cp,0x3041..=0x3096|0x309d..=0x309e) {
        char::from_u32(cp + 0x60).expect("kana")
    } else if !to_katakana && matches!(cp,0x30a1..=0x30f6|0x30fd..=0x30fe) {
        char::from_u32(cp - 0x60).expect("kana")
    } else {
        c
    }
}

fn map_width(input: &str, fullwidth: bool) -> Result<String, NlsError> {
    let mut out = String::new();
    if fullwidth {
        for c in input.chars() {
            if ucd::width(c) == "H" {
                ucd::append_mapping(&mut out, c, ucd::width_mapping(c));
            } else {
                out.push(ucd::reverse_width(c, "F").unwrap_or(c));
            }
        }
        normalize(&out, Form::Nfc)
    } else {
        for c in input.chars() {
            if ucd::width(c) == "F" {
                ucd::append_mapping(&mut out, c, ucd::width_mapping(c));
                continue;
            }
            if let Some(mapped) = ucd::reverse_width(c, "H") {
                out.push(mapped);
                continue;
            }
            if matches!(c, '\u{30a0}'..='\u{30ff}') {
                let decomp = normalize(c.encode_utf8(&mut [0; 4]), Form::Nfd)?;
                let mapped: Option<String> = decomp
                    .chars()
                    .map(|member| ucd::reverse_width(member, "H"))
                    .collect();
                if let Some(mapped) = mapped {
                    out.push_str(&mapped);
                    continue;
                }
            }
            out.push(c);
        }
        Ok(out)
    }
}

fn symbol(c: char) -> bool {
    matches!(ucd::category(c).as_bytes()[0], b'P' | b'S' | b'Z')
}

fn append_weights(key: &mut Vec<u8>, level: &[u32]) {
    for &weight in level {
        // Fixed-width base-254 representation reserves 0 for end of key
        // and 1 for level separation. Every transform is order-preserving.
        let mut digits = [0_u8; 5];
        let mut rest = weight;
        for d in digits.iter_mut().rev() {
            *d = (rest % 254) as u8 + 2;
            rest /= 254;
        }
        key.extend_from_slice(&digits);
    }
    key.push(1);
}

pub fn sort_key(input: &str, locale: &str, flags: u32) -> Result<Vec<u8>, NlsError> {
    if flags & !(SORT_FLAGS | LCMAP_SORTKEY | LCMAP_BYTEREV) != 0 {
        return Err(NlsError::InvalidFlags);
    }
    let mut text = input.to_owned();
    if flags & NORM_IGNOREWIDTH != 0 {
        text = width_fold(&text);
    }
    if flags & NORM_IGNOREKANATYPE != 0 {
        text = text.chars().map(|c| kana(c, true)).collect();
    }
    // Turkic folding precedes canonical decomposition so dotted capital I
    // retains its linguistic meaning.
    if turkic(locale, flags) && flags & (NORM_IGNORECASE | LINGUISTIC_IGNORECASE) != 0 {
        text = normalize(&text, Form::Nfc)?
            .chars()
            .map(|c| match c {
                'I' => 'ı',
                'İ' => 'i',
                _ => c,
            })
            .collect();
    }
    let canonical = normalize(&text, Form::Nfd)?;
    let mut primary = Vec::new();
    let mut secondary = Vec::new();
    let mut tertiary = Vec::new();
    let mut fourth = Vec::new();
    // NUL is unsortable in both linguistic comparison and the resulting key.
    let mut chars = canonical.chars().filter(|&c| c != '\0').peekable();
    while let Some(c) = chars.next() {
        if symbol(c) {
            if flags & NORM_IGNORESYMBOLS == 0 {
                fourth.extend([primary.len() as u32 + 1, c as u32 + 1]);
            }
            continue;
        }
        if ucd::category(c).starts_with('M') {
            if flags & NORM_IGNORENONSPACE == 0 {
                secondary.extend([primary.len() as u32 + 1, c as u32 + 1]);
            }
            continue;
        }
        if flags & SORT_DIGITSASNUMBERS != 0
            && let Some(digit) = ucd::decimal(c)
        {
            let mut digits = vec![digit];
            while let Some(d) = chars.peek().and_then(|c| ucd::decimal(*c)) {
                chars.next();
                digits.push(d);
            }
            let start = digits
                .iter()
                .position(|&d| d != 0)
                .unwrap_or(digits.len() - 1);
            primary.extend([b'0' as u32 + 1, (digits.len() - start) as u32]);
            primary.extend(digits[start..].iter().map(|&d| u32::from(d) + 1));
        } else {
            let folded = ucd::casefold(c.encode_utf8(&mut [0; 4]));
            primary.extend(folded.chars().map(|base| base as u32 + 1));
            if flags & (NORM_IGNORECASE | LINGUISTIC_IGNORECASE) == 0 {
                tertiary.push(if ucd::is_upper(c) { 1 } else { 2 });
            }
        }
    }
    let mut result = Vec::new();
    for level in [&primary, &secondary, &tertiary, &fourth] {
        append_weights(&mut result, level);
    }
    result.push(0);
    if flags & LCMAP_BYTEREV != 0 {
        // Swap bytes of each 16-bit word in the binary sort key.
        for pair in result.as_chunks_mut::<2>().0 {
            pair.swap(0, 1);
        }
    }
    Ok(result)
}

pub fn compare(left: &str, right: &str, locale: &str, flags: u32) -> Result<Ordering, NlsError> {
    if flags & !SORT_FLAGS != 0 {
        return Err(NlsError::InvalidFlags);
    }
    Ok(sort_key(left, locale, flags)?.cmp(&sort_key(right, locale, flags)?))
}

/// Compare uppercase forms of UTF-16 units without linguistic expansions.
/// Preserve malformed units as their original binary values.
pub fn compare_ordinal_units(left: &[u16], right: &[u16]) -> Ordering {
    fn ordinal(s: &[u16]) -> Vec<u16> {
        let mut output = Vec::with_capacity(s.len());
        for scalar in char::decode_utf16(s.iter().copied()) {
            match scalar {
                Ok(c) => {
                    let upper = ucd::uppercase(c.encode_utf8(&mut [0; 4]));
                    let mut iter = upper.chars();
                    let first = iter.next().unwrap_or(c);
                    let mapped = if iter.next().is_none() { first } else { c };
                    output.extend_from_slice(mapped.encode_utf16(&mut [0; 2]));
                }
                Err(error) => output.push(error.unpaired_surrogate()),
            }
        }
        output
    }
    ordinal(left).cmp(&ordinal(right))
}

pub fn compare_ordinal(left: &str, right: &str, ignore_case: bool) -> Ordering {
    if ignore_case {
        compare_ordinal_units(
            &left.encode_utf16().collect::<Vec<_>>(),
            &right.encode_utf16().collect::<Vec<_>>(),
        )
    } else {
        left.encode_utf16().cmp(right.encode_utf16())
    }
}

pub fn map(input: &str, locale: &str, flags: u32) -> Result<String, NlsError> {
    const FILTERS: u32 = NORM_IGNORENONSPACE | NORM_IGNORESYMBOLS;
    if flags & FILTERS != 0 {
        if flags & !FILTERS != 0 {
            return Err(NlsError::InvalidFlags);
        }
        let decomposed;
        let text = if flags & NORM_IGNORENONSPACE != 0 {
            decomposed = normalize(input, Form::Nfd)?;
            &decomposed
        } else {
            input
        };
        let filtered: String = text
            .chars()
            .filter(|&c| {
                (flags & NORM_IGNORENONSPACE == 0 || !ucd::category(c).starts_with('M'))
                    && (flags & NORM_IGNORESYMBOLS == 0 || !symbol(c))
            })
            .collect();
        return if flags & NORM_IGNORENONSPACE != 0 {
            normalize(&filtered, Form::Nfc)
        } else {
            Ok(filtered)
        };
    }
    let width_flags = LCMAP_HALFWIDTH | LCMAP_FULLWIDTH;
    let kana_flags = LCMAP_HIRAGANA | LCMAP_KATAKANA;
    let case_flags = LCMAP_TITLECASE;
    if flags == 0
        || flags & !(width_flags | kana_flags | case_flags | LCMAP_LINGUISTIC_CASING) != 0
        || flags & width_flags == width_flags
        || flags & kana_flags == kana_flags
        || (flags & LCMAP_LINGUISTIC_CASING != 0
            && !matches!(flags & case_flags, LCMAP_UPPERCASE | LCMAP_LOWERCASE))
    {
        return Err(NlsError::InvalidFlags);
    }
    let mut out = input.to_owned();
    if flags & case_flags != 0 {
        out = casing(&out, flags, locale, flags & case_flags);
    }
    if flags & kana_flags != 0 {
        if flags & LCMAP_HIRAGANA != 0 {
            // Convert only the halfwidth kana block before changing script.
            // A kana transformation must preserve unrelated Latin characters.
            let mut wide = String::new();
            for c in out.chars() {
                if matches!(c, '\u{ff66}'..='\u{ff9f}') {
                    ucd::append_mapping(&mut wide, c, ucd::width_mapping(c));
                } else {
                    wide.push(c);
                }
            }
            out = normalize(&wide, Form::Nfc)?;
        }
        out = out
            .chars()
            .map(|c| kana(c, flags & LCMAP_KATAKANA != 0))
            .collect();
    }
    if flags & width_flags != 0 {
        out = map_width(&out, flags & LCMAP_FULLWIDTH != 0)?;
    }
    Ok(out)
}

pub fn fold(input: &str, flags: u32) -> Result<String, NlsError> {
    if flags == 0
        || flags
            & !(MAP_FOLDCZONE
                | MAP_PRECOMPOSED
                | MAP_COMPOSITE
                | MAP_FOLDDIGITS
                | MAP_EXPAND_LIGATURES)
            != 0
        || flags & (MAP_PRECOMPOSED | MAP_COMPOSITE) == MAP_PRECOMPOSED | MAP_COMPOSITE
        || (flags & MAP_EXPAND_LIGATURES != 0 && flags & (MAP_PRECOMPOSED | MAP_COMPOSITE) != 0)
    {
        return Err(NlsError::InvalidFlags);
    }
    let mut out = String::new();
    for c in input.chars() {
        if flags & MAP_FOLDDIGITS != 0
            && let Some(d) = ucd::digit(c)
        {
            out.push(char::from(b'0' + d));
            continue;
        }
        if flags & MAP_EXPAND_LIGATURES != 0 {
            match c {
                'Æ' => out.push_str("AE"),
                'æ' => out.push_str("ae"),
                'Œ' => out.push_str("OE"),
                'œ' => out.push_str("oe"),
                'ß' => out.push_str("ss"),
                'ẞ' => out.push_str("SS"),
                'Ĳ' => out.push_str("IJ"),
                'ĳ' => out.push_str("ij"),
                '\u{fb00}'..='\u{fb06}' => {
                    out.push_str(&normalize(c.encode_utf8(&mut [0; 4]), Form::Nfkd)?)
                }
                _ => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    let compatibility = flags & MAP_FOLDCZONE != 0;
    if flags & MAP_COMPOSITE != 0 {
        normalize(&out, if compatibility { Form::Nfkd } else { Form::Nfd })
    } else if flags & MAP_PRECOMPOSED != 0 || compatibility {
        normalize(&out, if compatibility { Form::Nfkc } else { Form::Nfc })
    } else {
        Ok(out)
    }
}

#[cfg(test)]
mod documented_contract_tests {
    use super::*;

    #[test]
    fn linguistic_null_is_unsortable_but_ordinal_retains_it() {
        assert_eq!(sort_key("a\0b", "en-US", 0), sort_key("ab", "en-US", 0));
        assert_eq!(
            sort_key("1\0", "en-US", SORT_DIGITSASNUMBERS),
            sort_key("1", "en-US", SORT_DIGITSASNUMBERS)
        );
        assert_eq!(compare_ordinal("a\0b", "ab", false), Ordering::Less);
        assert_eq!(
            compare_ordinal_units(&[0xd800, b'a' as u16], &[0xd800, b'A' as u16]),
            Ordering::Equal
        );
    }

    #[test]
    fn standalone_mapping_filters_and_conflicting_fold_flags() {
        assert_eq!(
            map("Café!\0", "fr-FR", NORM_IGNORENONSPACE | NORM_IGNORESYMBOLS).unwrap(),
            "Cafe\0"
        );
        assert_eq!(map("각", "ko-KR", NORM_IGNORENONSPACE).unwrap(), "각");
        assert_eq!(
            map("café", "fr-FR", NORM_IGNORENONSPACE | LCMAP_UPPERCASE),
            Err(NlsError::InvalidFlags)
        );
        assert_eq!(
            fold("æ", MAP_EXPAND_LIGATURES | MAP_COMPOSITE),
            Err(NlsError::InvalidFlags)
        );
        assert_eq!(
            fold("æ", MAP_EXPAND_LIGATURES | MAP_PRECOMPOSED),
            Err(NlsError::InvalidFlags)
        );
    }
}
