// SPDX-License-Identifier: GPL-3.0-or-later
//! Scalar properties derived from Python 3.12's Unicode 15.0.0 database.
//! Regenerate with scripts/gen_ucd.py.
#[path = "ucd_data.rs"]
mod data;

type Range = (
    u32,
    u32,
    &'static str,
    u8,
    &'static str,
    &'static str,
    i8,
    i8,
    bool,
    bool,
    bool,
);

fn properties(c: char) -> &'static Range {
    let cp = c as u32;
    let index = data::RANGES.partition_point(|r| r.1 < cp);
    &data::RANGES[index]
}

pub fn category(c: char) -> &'static str {
    properties(c).2
}
pub fn combining(c: char) -> u8 {
    properties(c).3
}
pub fn bidi(c: char) -> &'static str {
    properties(c).4
}
pub fn width(c: char) -> &'static str {
    properties(c).5
}
pub fn decimal(c: char) -> Option<u8> {
    u8::try_from(properties(c).6).ok()
}
pub fn digit(c: char) -> Option<u8> {
    u8::try_from(properties(c).7).ok()
}
pub fn is_upper(c: char) -> bool {
    properties(c).8
}
pub fn is_lower(c: char) -> bool {
    properties(c).9
}
pub fn is_space(c: char) -> bool {
    // Python's isspace includes four C0 information separators outside
    // the Unicode White_Space property.
    properties(c).10 && !matches!(c, '\u{1c}'..='\u{1f}')
}

pub fn decomposition(c: char) -> Option<(bool, &'static [u32])> {
    let index = data::DECOMPS
        .binary_search_by_key(&(c as u32), |r| r.0)
        .ok()?;
    let (_, compatibility, seq) = data::DECOMPS[index];
    Some((compatibility, seq))
}

pub(crate) fn composition(a: char, b: char) -> Option<char> {
    let index = data::COMPOSITIONS
        .binary_search_by_key(&(a as u32, b as u32), |r| (r.0, r.1))
        .ok()?;
    char::from_u32(data::COMPOSITIONS[index].2)
}

fn mapping(c: char, table: &'static [(u32, &'static [u32])]) -> Option<&'static [u32]> {
    let index = table.binary_search_by_key(&(c as u32), |r| r.0).ok()?;
    Some(table[index].1)
}

pub(crate) fn append_mapping(out: &mut String, c: char, seq: Option<&[u32]>) {
    if let Some(seq) = seq {
        out.extend(
            seq.iter()
                .map(|&point| char::from_u32(point).expect("generated scalar")),
        );
    } else {
        out.push(c);
    }
}

fn map(s: &str, table: &'static [(u32, &'static [u32])]) -> String {
    let mut result = String::with_capacity(s.len());
    for c in s.chars() {
        append_mapping(&mut result, c, mapping(c, table));
    }
    result
}

pub fn lowercase(s: &str) -> String {
    map(s, data::LOWER)
}
pub fn uppercase(s: &str) -> String {
    map(s, data::UPPER)
}
pub fn casefold(s: &str) -> String {
    map(s, data::FOLD)
}

pub(crate) fn title(c: char, out: &mut String) {
    append_mapping(out, c, mapping(c, data::TITLE));
}

pub(crate) fn width_mapping(c: char) -> Option<&'static [u32]> {
    mapping(c, data::WIDTH)
}
pub(crate) fn reverse_width(c: char, target: &str) -> Option<char> {
    data::WIDTH.iter().find_map(|&(cp, seq)| {
        let candidate = char::from_u32(cp)?;
        (seq == [c as u32] && width(candidate) == target).then_some(candidate)
    })
}

/// RFC 3454 A.1 (unassigned), C.1.2/C.2.2/C.3–C.9 (prohibited),
/// D.1 (RandALCat), and D.2 (LCat), respectively.
pub(crate) const NAMEPREP_UNASSIGNED: u8 = 1;
pub(crate) const NAMEPREP_PROHIBITED: u8 = 2;
pub(crate) const NAMEPREP_RANDAL: u8 = 4;
pub(crate) const NAMEPREP_L: u8 = 8;

fn nameprep_properties(c: char) -> &'static (u32, u32, u8, u8) {
    let cp = c as u32;
    &data::NAMEPREP_RANGES[data::NAMEPREP_RANGES.partition_point(|r| r.1 < cp)]
}

pub(crate) fn nameprep_flags(c: char) -> u8 {
    nameprep_properties(c).3
}

pub(crate) fn nameprep_combining(c: char) -> u8 {
    nameprep_properties(c).2
}

pub(crate) fn nameprep_mapping(c: char) -> Option<&'static [u32]> {
    mapping(c, data::NAMEPREP_MAP)
}

pub(crate) fn nameprep_nfkd(c: char) -> Option<&'static [u32]> {
    mapping(c, data::NAMEPREP_NFKD)
}

pub(crate) fn nameprep_composition(a: char, b: char) -> Option<char> {
    let index = data::NAMEPREP_COMPOSITIONS
        .binary_search_by_key(&(a as u32, b as u32), |r| (r.0, r.1))
        .ok()?;
    char::from_u32(data::NAMEPREP_COMPOSITIONS[index].2)
}
