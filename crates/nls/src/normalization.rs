// SPDX-License-Identifier: GPL-3.0-or-later
//! Unicode 15.0 normalization following UAX #15. No stream-safe rewriting:
//! reject oversized inputs and bound expansion instead of changing text.
use crate::{NlsError, ucd};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Form {
    Nfc,
    Nfd,
    Nfkc,
    Nfkd,
}

const LIMIT: usize = 4 * 1024 * 1024;
const SBASE: u32 = 0xac00;
const LBASE: u32 = 0x1100;
const VBASE: u32 = 0x1161;
const TBASE: u32 = 0x11a7;
const LCOUNT: u32 = 19;
const VCOUNT: u32 = 21;
const TCOUNT: u32 = 28;
const NCOUNT: u32 = VCOUNT * TCOUNT;
const SCOUNT: u32 = LCOUNT * NCOUNT;

pub fn decode_utf16(input: &[u16]) -> Result<String, NlsError> {
    if input.len() > LIMIT {
        return Err(NlsError::Overflow);
    }
    String::from_utf16(input).map_err(|_| NlsError::InvalidUnicode)
}

fn push(out: &mut Vec<char>, c: char) -> Result<(), NlsError> {
    if out.len() >= LIMIT {
        return Err(NlsError::Overflow);
    }
    out.push(c);
    Ok(())
}

fn scalar(cp: u32) -> char {
    char::from_u32(cp).expect("UCD scalar")
}

fn decompose(c: char, compatibility: bool, out: &mut Vec<char>) -> Result<(), NlsError> {
    let cp = c as u32;
    if (SBASE..SBASE + SCOUNT).contains(&cp) {
        let index = cp - SBASE;
        push(out, scalar(LBASE + index / NCOUNT))?;
        push(out, scalar(VBASE + (index % NCOUNT) / TCOUNT))?;
        let suffix = index % TCOUNT;
        if suffix != 0 {
            push(out, scalar(TBASE + suffix))?;
        }
    } else if let Some((_, seq)) =
        ucd::decomposition(c).filter(|(compat, _)| !compat || compatibility)
    {
        for &member in seq {
            decompose(scalar(member), compatibility, out)?;
        }
    } else {
        push(out, c)?;
    }
    Ok(())
}

fn compose_pair(a: char, b: char, composition: fn(char, char) -> Option<char>) -> Option<char> {
    let (a_cp, b_cp) = (a as u32, b as u32);
    if (LBASE..LBASE + LCOUNT).contains(&a_cp) && (VBASE..VBASE + VCOUNT).contains(&b_cp) {
        return Some(scalar(
            SBASE + ((a_cp - LBASE) * VCOUNT + b_cp - VBASE) * TCOUNT,
        ));
    }
    if (SBASE..SBASE + SCOUNT).contains(&a_cp)
        && (a_cp - SBASE).is_multiple_of(TCOUNT)
        && (TBASE + 1..TBASE + TCOUNT).contains(&b_cp)
    {
        return Some(scalar(a_cp + b_cp - TBASE));
    }
    composition(a, b)
}

pub fn normalize(input: &str, form: Form) -> Result<String, NlsError> {
    if input.len() > LIMIT * 4 {
        return Err(NlsError::Overflow);
    }
    let mut decomposed = Vec::new();
    let compatibility = matches!(form, Form::Nfkc | Form::Nfkd);
    for c in input.chars() {
        decompose(c, compatibility, &mut decomposed)?;
    }
    Ok(finish(
        decomposed,
        !matches!(form, Form::Nfd | Form::Nfkd),
        ucd::combining,
        ucd::composition,
    ))
}

/// Nameprep is pinned to the Unicode 3.2 normalizer, including its historical
/// normalization corrections and composition exclusions.
pub(crate) fn normalize_nameprep(input: &str) -> Result<String, NlsError> {
    if input.len() > LIMIT * 4 {
        return Err(NlsError::Overflow);
    }
    let mut decomposed = Vec::new();
    for c in input.chars() {
        if (SBASE..SBASE + SCOUNT).contains(&(c as u32)) {
            // The algorithmic Hangul decomposition is shared by both versions.
            decompose(c, true, &mut decomposed)?;
        } else if let Some(seq) = ucd::nameprep_nfkd(c) {
            for &member in seq {
                push(&mut decomposed, scalar(member))?;
            }
        } else {
            push(&mut decomposed, c)?;
        }
    }
    Ok(finish(
        decomposed,
        true,
        ucd::nameprep_combining,
        ucd::nameprep_composition,
    ))
}

fn finish(
    mut decomposed: Vec<char>,
    compose: bool,
    combining: fn(char) -> u8,
    composition: fn(char, char) -> Option<char>,
) -> String {
    // A stable sort within each nonstarter run preserves equal-CCC order.
    let mut start = 0;
    for i in 0..decomposed.len() {
        if combining(decomposed[i]) == 0 {
            decomposed[start..i].sort_by_key(|&c| combining(c));
            start = i + 1;
        }
    }
    decomposed[start..].sort_by_key(|&c| combining(c));
    if !compose {
        return decomposed.into_iter().collect();
    }
    let mut output: Vec<char> = Vec::with_capacity(decomposed.len());
    let mut starter = None;
    let mut last_ccc = 0;
    for c in decomposed {
        let ccc = combining(c);
        if let Some(index) = starter
            && (last_ccc == 0 || last_ccc < ccc)
            && let Some(composed) = compose_pair(output[index], c, composition)
        {
            output[index] = composed;
            continue;
        }
        if ccc == 0 {
            starter = Some(output.len());
        }
        last_ccc = ccc;
        output.push(c);
    }
    output.into_iter().collect()
}

pub fn is_normalized(input: &str, form: Form) -> Result<bool, NlsError> {
    Ok(normalize(input, form)? == input)
}
