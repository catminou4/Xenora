// SPDX-License-Identifier: GPL-3.0-or-later

//! The host-side `PROPVARIANT` value model: coercion, comparison and the text
//! forms of GUIDs and property keys.
//!
//! Sources: Microsoft Learn, `PropVariantChangeType` (type conversion table,
//! range and canonical date-string conditions), `PropVariantCompareEx`
//! (comparison flags, empty ordering and the convert-the-second-operand
//! rule), `PropVariantToStringAlloc` (vector join), `PSPropertyKeyFromString`
//! and `PSStringFromPropertyKey` (the `{fmtid} pid` text form).
//!
//! Everything here is pure: no guest memory, no allocation callbacks. The
//! guest-memory marshaling lives in the parent module. Where Learn leaves a
//! detail open (overflow error codes, boolean text, float text, rounding),
//! the choice is a Xenora policy recorded in `docs/runtime/propsys.md`; none
//! of those policies has been compared with Windows.

use std::cmp::Ordering;

pub(super) const VT_EMPTY: u16 = 0;
pub(super) const VT_NULL: u16 = 1;
pub(super) const VT_I2: u16 = 2;
pub(super) const VT_I4: u16 = 3;
pub(super) const VT_R4: u16 = 4;
pub(super) const VT_R8: u16 = 5;
pub(super) const VT_CY: u16 = 6;
pub(super) const VT_DATE: u16 = 7;
pub(super) const VT_BSTR: u16 = 8;
pub(super) const VT_ERROR: u16 = 10;
pub(super) const VT_BOOL: u16 = 11;
pub(super) const VT_I1: u16 = 16;
pub(super) const VT_UI1: u16 = 17;
pub(super) const VT_UI2: u16 = 18;
pub(super) const VT_UI4: u16 = 19;
pub(super) const VT_I8: u16 = 20;
pub(super) const VT_UI8: u16 = 21;
pub(super) const VT_INT: u16 = 22;
pub(super) const VT_UINT: u16 = 23;
pub(super) const VT_LPSTR: u16 = 30;
pub(super) const VT_LPWSTR: u16 = 31;
pub(super) const VT_FILETIME: u16 = 64;
pub(super) const VT_BLOB: u16 = 65;
pub(super) const VT_CLSID: u16 = 72;
pub(super) const VT_VECTOR: u16 = 0x1000;

/// `DISP_E_TYPEMISMATCH`: the value cannot take the requested type.
pub(super) const TYPE_MISMATCH: i32 = 0x8002_0005u32 as i32;
/// `DISP_E_BADVARTYPE`: the type is not one this runtime models.
pub(super) const BAD_VARTYPE: i32 = 0x8002_0008u32 as i32;
/// `DISP_E_OVERFLOW`: the number does not fit the requested type.
pub(super) const OVERFLOW: i32 = 0x8002_000Au32 as i32;

/// A decoded `PROPVARIANT` of a type this runtime models.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PropValue {
    Empty,
    Null,
    I1(i8),
    Ui1(u8),
    I2(i16),
    Ui2(u16),
    I4(i32),
    Ui4(u32),
    I8(i64),
    Ui8(u64),
    Int(i32),
    Uint(u32),
    R4(f32),
    R8(f64),
    /// `CY`: a scaled 64-bit integer (ten-thousandths).
    Cy(i64),
    /// `DATE`: days since 1899-12-30.
    Date(f64),
    /// `VARIANT_BOOL`: zero or `-1`.
    Bool(i16),
    /// `SCODE`.
    Error(i32),
    /// 100-nanosecond ticks since 1601-01-01.
    Filetime(u64),
    Clsid([u8; 16]),
    /// ANSI bytes without the terminator.
    Lpstr(Vec<u8>),
    /// UTF-16 units without the terminator.
    Lpwstr(Vec<u16>),
    /// UTF-16 units without the terminator.
    Bstr(Vec<u16>),
    Blob(Vec<u8>),
    /// A one-dimensional vector of one scalar element type; every item has
    /// the type `element`.
    Vector {
        element: u16,
        items: Vec<PropValue>,
    },
}

/// Element types a vector may carry: the `CA*` structures of `propidl.h`.
pub(super) fn vector_element_supported(vt: u16) -> bool {
    matches!(
        vt,
        VT_I1
            | VT_UI1
            | VT_I2
            | VT_UI2
            | VT_I4
            | VT_UI4
            | VT_I8
            | VT_UI8
            | VT_R4
            | VT_R8
            | VT_CY
            | VT_DATE
            | VT_ERROR
            | VT_BOOL
            | VT_FILETIME
            | VT_CLSID
            | VT_LPSTR
            | VT_LPWSTR
            | VT_BSTR
    )
}

impl PropValue {
    /// The `vt` word of the value.
    pub(crate) fn vt(&self) -> u16 {
        match self {
            Self::Empty => VT_EMPTY,
            Self::Null => VT_NULL,
            Self::I1(_) => VT_I1,
            Self::Ui1(_) => VT_UI1,
            Self::I2(_) => VT_I2,
            Self::Ui2(_) => VT_UI2,
            Self::I4(_) => VT_I4,
            Self::Ui4(_) => VT_UI4,
            Self::I8(_) => VT_I8,
            Self::Ui8(_) => VT_UI8,
            Self::Int(_) => VT_INT,
            Self::Uint(_) => VT_UINT,
            Self::R4(_) => VT_R4,
            Self::R8(_) => VT_R8,
            Self::Cy(_) => VT_CY,
            Self::Date(_) => VT_DATE,
            Self::Bool(_) => VT_BOOL,
            Self::Error(_) => VT_ERROR,
            Self::Filetime(_) => VT_FILETIME,
            Self::Clsid(_) => VT_CLSID,
            Self::Lpstr(_) => VT_LPSTR,
            Self::Lpwstr(_) => VT_LPWSTR,
            Self::Bstr(_) => VT_BSTR,
            Self::Blob(_) => VT_BLOB,
            Self::Vector { element, .. } => VT_VECTOR | element,
        }
    }

    /// True for `VT_EMPTY`, `VT_NULL` and a vector without elements.
    pub(crate) fn is_empty_like(&self) -> bool {
        match self {
            Self::Empty | Self::Null => true,
            Self::Vector { items, .. } => items.is_empty(),
            _ => false,
        }
    }

    /// A budget estimate of the host memory the value holds.
    pub(crate) fn payload_bytes(&self) -> usize {
        let base = 32;
        base + match self {
            Self::Lpstr(bytes) | Self::Blob(bytes) => bytes.len(),
            Self::Lpwstr(units) | Self::Bstr(units) => units.len() * 2,
            Self::Vector { items, .. } => items.iter().map(Self::payload_bytes).sum(),
            _ => 0,
        }
    }
}

// ---------------------------------------------------------------------------
// GUID and property key text
// ---------------------------------------------------------------------------

fn hex_value(unit: u16) -> Option<u8> {
    match unit {
        0x30..=0x39 => Some((unit - 0x30) as u8),
        0x41..=0x46 => Some((unit - 0x41 + 10) as u8),
        0x61..=0x66 => Some((unit - 0x61 + 10) as u8),
        _ => None,
    }
}

/// `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` in upper case; the first three
/// fields are little-endian in memory.
pub(crate) fn format_guid(bytes: &[u8; 16]) -> String {
    let d1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let d2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let d3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    format!(
        "{{{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

/// Parse a GUID in its 36-character form with the braces required or absent
/// as a whole. Hex digits are case-insensitive.
fn parse_guid_core(units: &[u16], braced: bool) -> Option<[u8; 16]> {
    let inner = if braced {
        match units {
            [open, rest @ .., close] if *open == u16::from(b'{') && *close == u16::from(b'}') => {
                rest
            }
            _ => return None,
        }
    } else {
        units
    };
    if inner.len() != 36 {
        return None;
    }
    let mut digits = [0u8; 32];
    let mut count = 0;
    for (index, unit) in inner.iter().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if *unit != u16::from(b'-') {
                return None;
            }
            continue;
        }
        digits[count] = hex_value(*unit)?;
        count += 1;
    }
    let mut raw = [0u8; 16];
    for (index, pair) in digits.as_chunks::<2>().0.iter().enumerate() {
        raw[index] = pair[0] << 4 | pair[1];
    }
    let mut bytes = [0u8; 16];
    bytes[0..4]
        .copy_from_slice(&u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]).to_le_bytes());
    bytes[4..6].copy_from_slice(&u16::from_be_bytes([raw[4], raw[5]]).to_le_bytes());
    bytes[6..8].copy_from_slice(&u16::from_be_bytes([raw[6], raw[7]]).to_le_bytes());
    bytes[8..16].copy_from_slice(&raw[8..16]);
    Some(bytes)
}

/// A GUID with its braces, as `PSPropertyKeyFromString` requires.
pub(crate) fn parse_braced_guid(units: &[u16]) -> Option<[u8; 16]> {
    parse_guid_core(units, true)
}

/// A GUID with or without braces, as a CLSID text conversion accepts.
fn parse_guid_text(units: &[u16]) -> Option<[u8; 16]> {
    parse_guid_core(units, true).or_else(|| parse_guid_core(units, false))
}

/// `{fmtid} pid`, the form `PSStringFromPropertyKey` writes.
pub(crate) fn format_property_key(fmtid: &[u8; 16], pid: u32) -> String {
    format!("{} {pid}", format_guid(fmtid))
}

/// Parse `{fmtid} pid`: a braced GUID, one or more spaces and a decimal
/// property identifier that fits 32 bits, with nothing after it.
pub(crate) fn parse_property_key(units: &[u16]) -> Option<([u8; 16], u32)> {
    let close = units.iter().position(|unit| *unit == u16::from(b'}'))?;
    let fmtid = parse_braced_guid(&units[..=close])?;
    let rest = &units[close + 1..];
    let spaces = rest
        .iter()
        .take_while(|unit| **unit == u16::from(b' '))
        .count();
    if spaces == 0 {
        return None;
    }
    let digits = &rest[spaces..];
    if digits.is_empty() || digits.len() > 10 {
        return None;
    }
    let mut pid: u64 = 0;
    for unit in digits {
        let digit = match unit {
            0x30..=0x39 => u64::from(*unit - 0x30),
            _ => return None,
        };
        pid = pid * 10 + digit;
    }
    u32::try_from(pid).ok().map(|pid| (fmtid, pid))
}

// ---------------------------------------------------------------------------
// Calendar helpers
// ---------------------------------------------------------------------------

const TICKS_PER_MS: u64 = 10_000;
const TICKS_PER_SECOND: u64 = 10_000_000;
const TICKS_PER_DAY: u64 = 864_000_000_000;
/// Days from 1601-01-01 to 1970-01-01.
const DAYS_1601_TO_1970: i64 = 134_774;
/// Days from 1601-01-01 to the DATE epoch, 1899-12-30.
const DAYS_1601_TO_DATE_EPOCH: f64 = 109_205.0;
/// The last year the canonical text form can carry.
const MAX_YEAR: i64 = 9999;

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn month_length(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if leap_year(year) => 29,
        _ => 28,
    }
}

/// Year, month, day, hour, minute, second and millisecond of a FILETIME.
fn civil_of_ticks(ticks: u64) -> [i64; 7] {
    let days = (ticks / TICKS_PER_DAY) as i64;
    let rest = ticks % TICKS_PER_DAY;
    let (year, month, day) = civil_from_days(days - DAYS_1601_TO_1970);
    let seconds = rest / TICKS_PER_SECOND;
    let millis = (rest % TICKS_PER_SECOND) / TICKS_PER_MS;
    [
        year,
        month,
        day,
        (seconds / 3600) as i64,
        (seconds % 3600 / 60) as i64,
        (seconds % 60) as i64,
        millis as i64,
    ]
}

/// The canonical text form `yyyy/mm/dd:hh:mm:ss.fff`.
fn filetime_text(ticks: u64) -> Option<String> {
    let [year, month, day, hour, minute, second, millis] = civil_of_ticks(ticks);
    if year > MAX_YEAR {
        return None;
    }
    Some(format!(
        "{year:04}/{month:02}/{day:02}:{hour:02}:{minute:02}:{second:02}.{millis:03}"
    ))
}

fn parse_number_field(text: &str, width: usize) -> Option<i64> {
    if text.len() != width || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Parse `yyyy/mm/dd:hh:mm:ss.fff` into FILETIME ticks.
fn parse_filetime_text(text: &str) -> Option<u64> {
    let (date, time) = text.split_once(':')?;
    let mut date_fields = date.split('/');
    let year = parse_number_field(date_fields.next()?, 4)?;
    let month = parse_number_field(date_fields.next()?, 2)?;
    let day = parse_number_field(date_fields.next()?, 2)?;
    if date_fields.next().is_some() {
        return None;
    }
    let (clock, millis) = time.split_once('.')?;
    let mut clock_fields = clock.split(':');
    let hour = parse_number_field(clock_fields.next()?, 2)?;
    let minute = parse_number_field(clock_fields.next()?, 2)?;
    let second = parse_number_field(clock_fields.next()?, 2)?;
    if clock_fields.next().is_some() {
        return None;
    }
    let millis = parse_number_field(millis, 3)?;
    if !(1601..=MAX_YEAR).contains(&year)
        || !(1..=12).contains(&month)
        || day < 1
        || day > month_length(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = days_from_civil(year, month, day) + DAYS_1601_TO_1970;
    let days = u64::try_from(days).ok()?;
    let seconds = (hour * 3600 + minute * 60 + second) as u64;
    Some(days * TICKS_PER_DAY + seconds * TICKS_PER_SECOND + millis as u64 * TICKS_PER_MS)
}

/// FILETIME ticks as a `DATE`; the whole range after the DATE epoch is
/// representable.
fn filetime_to_date(ticks: u64) -> Result<f64, i32> {
    let days = ticks as f64 / TICKS_PER_DAY as f64 - DAYS_1601_TO_DATE_EPOCH;
    if days < 0.0 { Err(OVERFLOW) } else { Ok(days) }
}

/// A `DATE` as FILETIME ticks rounded to the millisecond. Dates before the
/// DATE epoch use the OLE negative-fraction encoding and are refused.
fn date_to_filetime(date: f64) -> Result<u64, i32> {
    if !date.is_finite() || date < 0.0 {
        return Err(OVERFLOW);
    }
    let ticks = (date + DAYS_1601_TO_DATE_EPOCH) * TICKS_PER_DAY as f64;
    if ticks >= u64::MAX as f64 {
        return Err(OVERFLOW);
    }
    let rounded = (ticks / TICKS_PER_MS as f64).round() as u64 * TICKS_PER_MS;
    Ok(rounded)
}

fn ticks_of(value: &PropValue) -> Option<u64> {
    match value {
        PropValue::Filetime(ticks) => Some(*ticks),
        PropValue::Date(date) => date_to_filetime(*date).ok(),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Coercion
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Number {
    Int(i128),
    Float(f64),
}

fn number_of(value: &PropValue) -> Option<Number> {
    Some(match value {
        PropValue::I1(v) => Number::Int(i128::from(*v)),
        PropValue::Ui1(v) => Number::Int(i128::from(*v)),
        PropValue::I2(v) => Number::Int(i128::from(*v)),
        PropValue::Ui2(v) => Number::Int(i128::from(*v)),
        PropValue::I4(v) | PropValue::Int(v) => Number::Int(i128::from(*v)),
        PropValue::Ui4(v) | PropValue::Uint(v) => Number::Int(i128::from(*v)),
        PropValue::I8(v) => Number::Int(i128::from(*v)),
        PropValue::Ui8(v) => Number::Int(i128::from(*v)),
        PropValue::R4(v) => Number::Float(f64::from(*v)),
        PropValue::R8(v) => Number::Float(*v),
        PropValue::Bool(v) => Number::Int(i128::from(*v != 0)),
        _ => return None,
    })
}

/// The UTF-16 units of a string value; ANSI bytes decode as UTF-8, the
/// runtime's ANSI code page.
fn string_units(value: &PropValue) -> Option<Vec<u16>> {
    match value {
        PropValue::Lpwstr(units) | PropValue::Bstr(units) => Some(units.clone()),
        PropValue::Lpstr(bytes) => Some(String::from_utf8_lossy(bytes).encode_utf16().collect()),
        _ => None,
    }
}

fn units_to_string(units: &[u16]) -> String {
    String::from_utf16_lossy(units)
}

fn parse_number_text(text: &str) -> Option<Number> {
    let text = text.trim();
    if let Ok(value) = text.parse::<i128>() {
        return Some(Number::Int(value));
    }
    match text.parse::<f64>() {
        Ok(value) if value.is_finite() => Some(Number::Float(value)),
        _ => None,
    }
}

fn integer_range(vt: u16) -> Option<(i128, i128)> {
    Some(match vt {
        VT_I2 => (i128::from(i16::MIN), i128::from(i16::MAX)),
        VT_I4 => (i128::from(i32::MIN), i128::from(i32::MAX)),
        VT_I8 => (i128::from(i64::MIN), i128::from(i64::MAX)),
        VT_UI2 => (0, i128::from(u16::MAX)),
        VT_UI4 => (0, i128::from(u32::MAX)),
        VT_UI8 => (0, i128::from(u64::MAX)),
        _ => return None,
    })
}

fn to_integer(number: Number, min: i128, max: i128) -> Result<i128, i32> {
    let value = match number {
        Number::Int(value) => value,
        Number::Float(value) => {
            if !value.is_finite() {
                return Err(OVERFLOW);
            }
            // Ties round to even, as `VariantChangeType` does; Learn does not
            // state the rule for `PropVariantChangeType`.
            let rounded = value.round_ties_even();
            if rounded < min as f64 || rounded > max as f64 {
                return Err(OVERFLOW);
            }
            rounded as i128
        }
    };
    if value < min || value > max {
        return Err(OVERFLOW);
    }
    Ok(value)
}

fn integer_value(vt: u16, value: i128) -> PropValue {
    match vt {
        VT_I2 => PropValue::I2(value as i16),
        VT_I4 => PropValue::I4(value as i32),
        VT_I8 => PropValue::I8(value as i64),
        VT_UI2 => PropValue::Ui2(value as u16),
        VT_UI4 => PropValue::Ui4(value as u32),
        _ => PropValue::Ui8(value as u64),
    }
}

fn float_text(value: f64) -> String {
    format!("{value}")
}

fn text_of(value: &PropValue) -> Result<String, i32> {
    if let Some(units) = string_units(value) {
        return Ok(units_to_string(&units));
    }
    if let Some(number) = number_of(value) {
        return Ok(match (value, number) {
            (PropValue::Bool(v), _) => if *v != 0 { "True" } else { "False" }.to_owned(),
            (_, Number::Int(v)) => v.to_string(),
            (_, Number::Float(v)) => float_text(v),
        });
    }
    match value {
        PropValue::Empty => Ok(String::new()),
        PropValue::Clsid(guid) => Ok(format_guid(guid)),
        PropValue::Filetime(ticks) => filetime_text(*ticks).ok_or(OVERFLOW),
        PropValue::Date(date) => filetime_text(date_to_filetime(*date)?).ok_or(OVERFLOW),
        PropValue::Error(code) => Ok(code.to_string()),
        _ => Err(TYPE_MISMATCH),
    }
}

fn bool_from_text(text: &str) -> Option<bool> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("true") {
        return Some(true);
    }
    if text.eq_ignore_ascii_case("false") {
        return Some(false);
    }
    match parse_number_text(text)? {
        Number::Int(value) => Some(value != 0),
        Number::Float(value) => Some(value != 0.0),
    }
}

/// `PropVariantChangeType`: the documented table of source and destination
/// types, range-checked numerics, canonical date strings, a single-element
/// vector reading as its element, and `VT_EMPTY` reading as the zero value.
///
/// Errors are `DISP_E_*` codes chosen by Xenora; Learn only says an error is
/// returned.
pub(crate) fn change_type(source: &PropValue, vt: u16) -> Result<PropValue, i32> {
    if let PropValue::Vector { items, .. } = source {
        if vt & VT_VECTOR != 0 {
            return if source.vt() == vt {
                Ok(source.clone())
            } else {
                Err(TYPE_MISMATCH)
            };
        }
        return match items.as_slice() {
            [only] => change_type(only, vt),
            _ => Err(TYPE_MISMATCH),
        };
    }
    if vt & VT_VECTOR != 0 {
        return Err(BAD_VARTYPE);
    }
    if source.vt() == vt {
        return Ok(source.clone());
    }
    match vt {
        VT_I2 | VT_I4 | VT_I8 | VT_UI2 | VT_UI4 | VT_UI8 => {
            let (min, max) = integer_range(vt).ok_or(BAD_VARTYPE)?;
            let number = match source {
                PropValue::Empty => Number::Int(0),
                _ => {
                    if let Some(units) = string_units(source) {
                        match parse_number_text(&units_to_string(&units)) {
                            Some(Number::Int(value)) => Number::Int(value),
                            _ => return Err(TYPE_MISMATCH),
                        }
                    } else {
                        number_of(source).ok_or(TYPE_MISMATCH)?
                    }
                }
            };
            Ok(integer_value(vt, to_integer(number, min, max)?))
        }
        VT_R8 => {
            let number = match source {
                PropValue::Empty => Number::Int(0),
                _ => {
                    if let Some(units) = string_units(source) {
                        parse_number_text(&units_to_string(&units)).ok_or(TYPE_MISMATCH)?
                    } else {
                        number_of(source).ok_or(TYPE_MISMATCH)?
                    }
                }
            };
            Ok(PropValue::R8(match number {
                Number::Int(value) => value as f64,
                Number::Float(value) => value,
            }))
        }
        VT_BOOL => {
            let truth = match source {
                PropValue::Empty => false,
                _ => {
                    if let Some(units) = string_units(source) {
                        bool_from_text(&units_to_string(&units)).ok_or(TYPE_MISMATCH)?
                    } else {
                        match number_of(source).ok_or(TYPE_MISMATCH)? {
                            Number::Int(value) => value != 0,
                            Number::Float(value) => value != 0.0,
                        }
                    }
                }
            };
            Ok(PropValue::Bool(if truth { -1 } else { 0 }))
        }
        VT_LPWSTR | VT_BSTR => {
            let units: Vec<u16> = text_of(source)?.encode_utf16().collect();
            Ok(if vt == VT_LPWSTR {
                PropValue::Lpwstr(units)
            } else {
                PropValue::Bstr(units)
            })
        }
        VT_FILETIME => match source {
            PropValue::Date(date) => date_to_filetime(*date).map(PropValue::Filetime),
            _ => {
                let units = string_units(source).ok_or(TYPE_MISMATCH)?;
                parse_filetime_text(&units_to_string(&units))
                    .map(PropValue::Filetime)
                    .ok_or(TYPE_MISMATCH)
            }
        },
        VT_DATE => match source {
            PropValue::Filetime(ticks) => filetime_to_date(*ticks).map(PropValue::Date),
            _ => {
                let units = string_units(source).ok_or(TYPE_MISMATCH)?;
                let ticks = parse_filetime_text(&units_to_string(&units)).ok_or(TYPE_MISMATCH)?;
                filetime_to_date(ticks).map(PropValue::Date)
            }
        },
        VT_CLSID => {
            let units = string_units(source).ok_or(TYPE_MISMATCH)?;
            parse_guid_text(&units)
                .map(PropValue::Clsid)
                .ok_or(TYPE_MISMATCH)
        }
        _ => Err(BAD_VARTYPE),
    }
}

/// The text `PropVariantToStringAlloc` returns: a string value as it is, a
/// vector joined with `"; "`, `VT_EMPTY` as the empty string and everything
/// else through `PropVariantChangeType`. Blobs have no documented text form
/// and are refused.
pub(crate) fn to_string_units(value: &PropValue) -> Result<Vec<u16>, i32> {
    match value {
        PropValue::Vector { items, .. } => {
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                parts.push(text_of(item)?);
            }
            Ok(parts.join("; ").encode_utf16().collect())
        }
        PropValue::Blob(_) | PropValue::Null => Err(TYPE_MISMATCH),
        _ => Ok(text_of(value)?.encode_utf16().collect()),
    }
}

/// `InitPropVariantFromStringAsVector`: split at semicolons, trim whitespace
/// and drop empty items; no items gives `VT_EMPTY`.
pub(crate) fn string_as_vector(units: &[u16]) -> PropValue {
    let text = units_to_string(units);
    let items: Vec<PropValue> = text
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| PropValue::Lpwstr(part.encode_utf16().collect()))
        .collect();
    if items.is_empty() {
        PropValue::Empty
    } else {
        PropValue::Vector {
            element: VT_LPWSTR,
            items,
        }
    }
}

// ---------------------------------------------------------------------------
// Comparison
// ---------------------------------------------------------------------------

/// A comparison request this runtime refuses rather than guesses.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CompareError {
    /// A flag, unit or operand type outside the modelled set.
    Unsupported,
}

const PVCF_TREATEMPTYASGREATERTHAN: u32 = 0x1;
const PVCF_USESTRCMP: u32 = 0x2;
const PVCF_USESTRCMPC: u32 = 0x4;
const PVCF_USESTRCMPI: u32 = 0x8;
const PVCF_USESTRCMPIC: u32 = 0x10;
const PVCF_KNOWN: u32 = 0x1f;
const STRING_MODE_FLAGS: u32 =
    PVCF_USESTRCMP | PVCF_USESTRCMPC | PVCF_USESTRCMPI | PVCF_USESTRCMPIC;
const PVCU_MAX: u32 = 6;

#[derive(Clone, Copy)]
enum StringMode {
    Logical,
    Ordinal,
    OrdinalIgnoreCase,
}

fn fold(character: char) -> char {
    character.to_lowercase().next().unwrap_or(character)
}

fn digit_run(characters: &[char], start: usize) -> (&[char], usize) {
    let mut end = start;
    while end < characters.len() && characters[end].is_ascii_digit() {
        end += 1;
    }
    let digits = &characters[start..end];
    let first = digits
        .iter()
        .position(|c| *c != '0')
        .unwrap_or(digits.len());
    (&digits[first..], end)
}

fn logical_compare(left: &[u16], right: &[u16]) -> Ordering {
    let fold_all = |units: &[u16]| -> Vec<char> {
        char::decode_utf16(units.iter().copied())
            .map(|unit| fold(unit.unwrap_or(char::REPLACEMENT_CHARACTER)))
            .collect()
    };
    let (a, b) = (fold_all(left), fold_all(right));
    let (mut i, mut j) = (0, 0);
    loop {
        match (a.get(i), b.get(j)) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let (run_a, next_i) = digit_run(&a, i);
                let (run_b, next_j) = digit_run(&b, j);
                let order = run_a.len().cmp(&run_b.len()).then_with(|| run_a.cmp(run_b));
                if order != Ordering::Equal {
                    return order;
                }
                i = next_i;
                j = next_j;
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(y);
                }
                i += 1;
                j += 1;
            }
        }
    }
}

fn compare_strings(left: &[u16], right: &[u16], mode: StringMode) -> Ordering {
    match mode {
        StringMode::Logical => logical_compare(left, right),
        StringMode::Ordinal => left.cmp(right),
        StringMode::OrdinalIgnoreCase => {
            let fold_all = |units: &[u16]| -> Vec<char> {
                char::decode_utf16(units.iter().copied())
                    .map(|unit| fold(unit.unwrap_or(char::REPLACEMENT_CHARACTER)))
                    .collect()
            };
            fold_all(left).cmp(&fold_all(right))
        }
    }
}

fn compare_numbers(left: Number, right: Number) -> Ordering {
    match (left, right) {
        (Number::Int(a), Number::Int(b)) => a.cmp(&b),
        (a, b) => {
            let widen = |number: Number| match number {
                Number::Int(value) => value as f64,
                Number::Float(value) => value,
            };
            widen(a).total_cmp(&widen(b))
        }
    }
}

/// The key two times compare on at a unit: raw ticks by default, otherwise
/// the civil fields down to the unit.
fn time_key(ticks: u64, unit: u32) -> [i64; 6] {
    if unit == 0 {
        return [ticks as i64, 0, 0, 0, 0, 0];
    }
    let civil = civil_of_ticks(ticks);
    let mut key = [civil[0], civil[1], civil[2], civil[3], civil[4], civil[5]];
    // Units 1..=6 are second, minute, hour, day, month, year.
    let keep = match unit {
        1 => 6,
        2 => 5,
        3 => 4,
        4 => 3,
        5 => 2,
        _ => 1,
    };
    for field in key.iter_mut().skip(keep) {
        *field = 0;
    }
    key
}

fn ordering_value(ordering: Ordering) -> i32 {
    match ordering {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Class {
    Number,
    Text,
    Time,
    Other,
}

fn class_of(value: &PropValue) -> Class {
    if number_of(value).is_some() {
        Class::Number
    } else if string_units(value).is_some() {
        Class::Text
    } else if matches!(value, PropValue::Filetime(_) | PropValue::Date(_)) {
        Class::Time
    } else {
        Class::Other
    }
}

/// `PropVariantCompareEx`: `-1`, `0` or `1`.
///
/// Empty, null and zero-element vectors order before everything else unless
/// `PVCF_TREATEMPTYASGREATERTHAN` is set. Operands of different classes
/// convert the second to the type of the first, as Learn documents; when the
/// conversion fails the types order by their `vt` word. Two numbers of
/// different types compare by exact value rather than after a lossy
/// conversion. The four string flags select ordinal comparison with or
/// without case folding; locale collation is not reproduced. Types Learn
/// does not list as comparable (CLSID, blob, non-empty vectors) and
/// undocumented flags or units are refused.
pub(crate) fn compare(
    left: &PropValue,
    right: &PropValue,
    unit: u32,
    flags: u32,
) -> Result<i32, CompareError> {
    if flags & !PVCF_KNOWN != 0 || (flags & STRING_MODE_FLAGS).count_ones() > 1 || unit > PVCU_MAX {
        return Err(CompareError::Unsupported);
    }
    let mode = match flags & STRING_MODE_FLAGS {
        0 => StringMode::Logical,
        PVCF_USESTRCMP | PVCF_USESTRCMPC => StringMode::Ordinal,
        _ => StringMode::OrdinalIgnoreCase,
    };
    let empty_high = flags & PVCF_TREATEMPTYASGREATERTHAN != 0;
    match (left.is_empty_like(), right.is_empty_like()) {
        (true, true) => return Ok(0),
        (true, false) => return Ok(if empty_high { 1 } else { -1 }),
        (false, true) => return Ok(if empty_high { -1 } else { 1 }),
        (false, false) => {}
    }
    let (class_left, class_right) = (class_of(left), class_of(right));
    if class_left == Class::Other || class_right == Class::Other {
        return Err(CompareError::Unsupported);
    }
    if class_left == class_right {
        return Ok(ordering_value(match class_left {
            Class::Number => {
                // Both operands are numbers by the class test.
                let (a, b) = (number_of(left), number_of(right));
                match (a, b) {
                    (Some(a), Some(b)) => compare_numbers(a, b),
                    _ => return Err(CompareError::Unsupported),
                }
            }
            Class::Text => match (string_units(left), string_units(right)) {
                (Some(a), Some(b)) => compare_strings(&a, &b, mode),
                _ => return Err(CompareError::Unsupported),
            },
            _ => match (ticks_of(left), ticks_of(right)) {
                (Some(a), Some(b)) => time_key(a, unit).cmp(&time_key(b, unit)),
                _ => return Err(CompareError::Unsupported),
            },
        }));
    }
    // Different classes: convert the second operand to the first's type.
    match change_type(right, left.vt()) {
        Ok(converted) => compare(left, &converted, unit, flags),
        Err(_) => Ok(ordering_value(left.vt().cmp(&right.vt()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn units(text: &str) -> Vec<u16> {
        text.encode_utf16().collect()
    }

    #[test]
    fn property_key_text_round_trips_and_rejects_malformed_text() {
        let fmtid = parse_braced_guid(&units("{F29F85E0-4FF9-1068-AB91-08002B27B3D9}")).unwrap();
        assert_eq!(
            parse_property_key(&units("{F29F85E0-4FF9-1068-AB91-08002B27B3D9} 2")),
            Some((fmtid, 2))
        );
        assert_eq!(
            format_property_key(&fmtid, 4_294_967_295),
            "{F29F85E0-4FF9-1068-AB91-08002B27B3D9} 4294967295"
        );
        for bad in [
            "",
            "{F29F85E0-4FF9-1068-AB91-08002B27B3D9}",
            "{F29F85E0-4FF9-1068-AB91-08002B27B3D9}2",
            "{F29F85E0-4FF9-1068-AB91-08002B27B3D9} ",
            "{F29F85E0-4FF9-1068-AB91-08002B27B3D9} 4294967296",
            "{F29F85E0-4FF9-1068-AB91-08002B27B3D9} 2x",
            "{F29F85E0-4FF9-1068-AB91-08002B27B3D9} -1",
            "F29F85E0-4FF9-1068-AB91-08002B27B3D9 2",
            "{F29F85E0-4FF9-1068-AB91-08002B27B3DG} 2",
            "{F29F85E049FF9-1068-AB91-08002B27B3D9} 2",
        ] {
            assert_eq!(parse_property_key(&units(bad)), None, "{bad:?}");
        }
    }

    #[test]
    fn numeric_conversion_is_range_checked() {
        assert_eq!(change_type(&PropValue::I4(-1), VT_UI4), Err(OVERFLOW));
        assert_eq!(change_type(&PropValue::Ui4(65_536), VT_UI2), Err(OVERFLOW));
        assert_eq!(
            change_type(&PropValue::Ui4(65_535), VT_UI2),
            Ok(PropValue::Ui2(65_535))
        );
        assert_eq!(
            change_type(&PropValue::R8(2.5), VT_I4),
            Ok(PropValue::I4(2))
        );
        assert_eq!(
            change_type(&PropValue::R8(3.5), VT_I4),
            Ok(PropValue::I4(4))
        );
        assert_eq!(
            change_type(&PropValue::Lpwstr(units(" 42 ")), VT_I8),
            Ok(PropValue::I8(42))
        );
        assert_eq!(
            change_type(&PropValue::Lpwstr(units("4.5")), VT_I8),
            Err(TYPE_MISMATCH)
        );
        assert_eq!(change_type(&PropValue::Empty, VT_I4), Ok(PropValue::I4(0)));
        assert_eq!(
            change_type(&PropValue::Filetime(1), VT_I4),
            Err(TYPE_MISMATCH)
        );
    }

    #[test]
    fn dates_use_the_canonical_text_form() {
        // 2007/01/30 12:00:00.000, the Learn example.
        let ticks = parse_filetime_text("2007/01/30:12:00:00.000").unwrap();
        assert_eq!(ticks, 128_146_320_000_000_000);
        assert_eq!(
            filetime_text(ticks).as_deref(),
            Some("2007/01/30:12:00:00.000")
        );
        assert_eq!(
            change_type(
                &PropValue::Lpwstr(units("2007/01/30:12:00:00.000")),
                VT_FILETIME
            ),
            Ok(PropValue::Filetime(ticks))
        );
        assert_eq!(
            change_type(&PropValue::Filetime(ticks), VT_DATE),
            Ok(PropValue::Date(39_112.5))
        );
        assert_eq!(
            change_type(&PropValue::Date(39_112.5), VT_FILETIME),
            Ok(PropValue::Filetime(ticks))
        );
        assert_eq!(
            parse_filetime_text("2007/02/30:12:00:00.000"),
            None,
            "30 February does not exist"
        );
        assert_eq!(parse_filetime_text("2007/01/30 12:00:00.000"), None);
        assert_eq!(parse_filetime_text("2007/01/30:12:00:00"), None);
    }

    #[test]
    fn single_element_vectors_read_as_their_element() {
        let one = PropValue::Vector {
            element: VT_I4,
            items: vec![PropValue::I4(7)],
        };
        assert_eq!(change_type(&one, VT_I8), Ok(PropValue::I8(7)));
        let two = PropValue::Vector {
            element: VT_I4,
            items: vec![PropValue::I4(7), PropValue::I4(8)],
        };
        assert_eq!(change_type(&two, VT_I8), Err(TYPE_MISMATCH));
        assert_eq!(
            to_string_units(&PropValue::Vector {
                element: VT_I4,
                items: vec![PropValue::I4(3), PropValue::I4(1), PropValue::I4(4)],
            }),
            Ok(units("3; 1; 4"))
        );
    }

    #[test]
    fn string_vectors_split_trim_and_drop_empty_items() {
        assert_eq!(
            string_as_vector(&units(" a; b ;;c ")),
            PropValue::Vector {
                element: VT_LPWSTR,
                items: vec![
                    PropValue::Lpwstr(units("a")),
                    PropValue::Lpwstr(units("b")),
                    PropValue::Lpwstr(units("c")),
                ],
            }
        );
        assert_eq!(string_as_vector(&units(" ; ")), PropValue::Empty);
    }

    #[test]
    fn comparison_follows_the_documented_ordering_rules() {
        let cmp = |a: &PropValue, b: &PropValue, unit, flags| compare(a, b, unit, flags);
        assert_eq!(
            cmp(&PropValue::I4(3), &PropValue::I8(5_000_000_000), 0, 0),
            Ok(-1)
        );
        assert_eq!(cmp(&PropValue::I4(3), &PropValue::R8(2.5), 0, 0), Ok(1));
        assert_eq!(
            cmp(&PropValue::Ui8(u64::MAX), &PropValue::I4(-1), 0, 0),
            Ok(1)
        );
        assert_eq!(cmp(&PropValue::Empty, &PropValue::I4(0), 0, 0), Ok(-1));
        assert_eq!(cmp(&PropValue::Empty, &PropValue::I4(0), 0, 1), Ok(1));
        assert_eq!(cmp(&PropValue::Empty, &PropValue::Null, 0, 0), Ok(0));
        let empty_vector = PropValue::Vector {
            element: VT_I4,
            items: Vec::new(),
        };
        assert_eq!(cmp(&empty_vector, &PropValue::I4(0), 0, 0), Ok(-1));
        // A string operand converts to the type of the first operand.
        assert_eq!(
            cmp(&PropValue::I4(10), &PropValue::Lpwstr(units("9")), 0, 0),
            Ok(1)
        );
        assert_eq!(
            cmp(&PropValue::Lpwstr(units("10")), &PropValue::I4(9), 0, 0),
            Ok(1)
        );
        // Default strings compare logically, the string flags compare ordinally.
        let (a, b) = (
            PropValue::Lpwstr(units("file10")),
            PropValue::Lpwstr(units("file9")),
        );
        assert_eq!(cmp(&a, &b, 0, 0), Ok(1));
        assert_eq!(cmp(&a, &b, 0, 2), Ok(-1));
        let (upper, lower) = (
            PropValue::Lpwstr(units("ABC")),
            PropValue::Lpwstr(units("abc")),
        );
        assert_eq!(cmp(&upper, &lower, 0, 2), Ok(-1));
        assert_eq!(cmp(&upper, &lower, 0, 8), Ok(0));
        assert_eq!(cmp(&upper, &lower, 0, 0), Ok(0));
        // Time units truncate.
        let noon = PropValue::Filetime(128_146_320_000_000_000);
        let later = PropValue::Filetime(128_146_320_000_000_000 + 5 * TICKS_PER_SECOND);
        assert_eq!(cmp(&noon, &later, 0, 0), Ok(-1));
        assert_eq!(cmp(&noon, &later, 2, 0), Ok(0));
        assert_eq!(cmp(&noon, &later, 1, 0), Ok(-1));
    }

    #[test]
    fn comparison_refuses_what_learn_does_not_define() {
        let (a, b) = (PropValue::I4(1), PropValue::I4(1));
        assert_eq!(compare(&a, &b, 0, 0x20), Err(CompareError::Unsupported));
        assert_eq!(compare(&a, &b, 0, 0x6), Err(CompareError::Unsupported));
        assert_eq!(compare(&a, &b, 7, 0), Err(CompareError::Unsupported));
        let blob = PropValue::Blob(vec![1]);
        assert_eq!(compare(&blob, &blob, 0, 0), Err(CompareError::Unsupported));
        let clsid = PropValue::Clsid([1; 16]);
        assert_eq!(
            compare(&clsid, &clsid, 0, 0),
            Err(CompareError::Unsupported)
        );
    }
}
