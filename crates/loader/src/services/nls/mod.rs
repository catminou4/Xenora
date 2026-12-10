// SPDX-License-Identifier: GPL-3.0-or-later

//! National Language Support: the timezone engine, date/time/number/currency
//! formatting, locale identity, collation, geolocation, code pages and
//! Unicode normalization.
//!
//! Every table here is public, documented data or a documented algorithm:
//! the Gregorian calendar, the public `winnls.h` and `timezoneapi.h`
//! constants, the Unicode Standard Annex #15 decomposition data for the
//! repertoire Xenora models, and RFC 3492 for Punycode. Nothing is read from
//! the host's regional settings, timezone database or locale files, so two
//! machines produce the same guest answers.
//!
//! Scope is bounded deliberately. `docs/runtime/nls-timezone.md` records
//! which locales, timezones and normalization repertoire are modelled and
//! which Windows behaviours are not. Unknown names and calendars are refused
//! with the documented error instead of being answered with another
//! culture's data.

mod collate;
mod format;
mod geo;
pub(crate) mod handlers;
mod normaliz;
pub(crate) mod timezone;

pub(crate) use timezone::NlsState;
pub(crate) use timezone::SystemTime;

/// Guest-visible Windows error values used across this module.
pub(crate) const ERROR_SUCCESS: u32 = 0;
pub(crate) const ERROR_INVALID_PARAMETER: u32 = 87;
pub(crate) const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
pub(crate) const ERROR_INVALID_NAME: u32 = 123;
pub(crate) const ERROR_NO_MORE_ITEMS: u32 = 259;
pub(crate) const ERROR_INVALID_FLAGS: u32 = 1004;
pub(crate) const ERROR_NO_UNICODE_TRANSLATION: u32 = 1113;

/// The `TIME_ZONE_ID_*` values both timezone getters return.
pub(crate) const TIME_ZONE_ID_UNKNOWN: u32 = 0;
pub(crate) const TIME_ZONE_ID_STANDARD: u32 = 1;
pub(crate) const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
pub(crate) const TIME_ZONE_ID_INVALID: u32 = 0xFFFF_FFFF;

/// `FILE_TO_UNIX_EPOCH` is the number of 100-nanosecond intervals between
/// 1601-01-01 and 1970-01-01, the documented FILETIME epoch.
pub(crate) const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

/// A minimal UTF-8 to UTF-16 conversion for the catalogue's ASCII and
/// accented text. `char::encode_utf16` is the standard's own conversion.
pub(crate) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Read a bounded NUL-terminated wide string, returning the units before the
/// terminator. A missing terminator inside `limit` is an error rather than a
/// silent read past the caller's buffer.
pub(crate) fn read_wide_terminated(
    memory: &crate::memory::GuestMemory,
    address: u64,
    limit: usize,
) -> Result<Vec<u16>, crate::cpu::ExitReason> {
    let mut units = Vec::new();
    for index in 0..limit {
        let unit = memory
            .read_u16(address + index as u64 * 2)
            .map_err(crate::cpu::ExitReason::MemoryFault)?;
        if unit == 0 {
            return Ok(units);
        }
        units.push(unit);
    }
    Err(crate::cpu::ExitReason::MemoryFault(
        crate::memory::MemoryError::UnmappedAddress(address),
    ))
}

/// Read a whole wide buffer of `count` units, or a terminated string when
/// `count` is negative. A null pointer with a negative count is empty.
pub(crate) fn read_wide_counted(
    memory: &crate::memory::GuestMemory,
    address: u64,
    count: i32,
) -> Result<Vec<u16>, crate::cpu::ExitReason> {
    if address == 0 {
        return Ok(Vec::new());
    }
    if count < 0 {
        return read_wide_terminated(memory, address, 0x1_0000);
    }
    let mut units = Vec::with_capacity(count as usize);
    for index in 0..count as u64 {
        units.push(
            memory
                .read_u16(address + index * 2)
                .map_err(crate::cpu::ExitReason::MemoryFault)?,
        );
    }
    Ok(units)
}

/// `CompareString*` return values.
pub(crate) const CSTR_LESS_THAN: i32 = 1;
pub(crate) const CSTR_EQUAL: i32 = 2;
pub(crate) const CSTR_GREATER_THAN: i32 = 3;

/// The documented comparison modifiers.
pub(crate) const NORM_IGNORECASE: u32 = 0x0000_0001;
pub(crate) const NORM_IGNORENONSPACE: u32 = 0x0000_0002;
pub(crate) const NORM_IGNORESYMBOLS: u32 = 0x0000_0004;
pub(crate) const LINGUISTIC_IGNORECASE: u32 = 0x0000_0010;
pub(crate) const LINGUISTIC_IGNOREDIACRITIC: u32 = 0x0000_0020;
pub(crate) const SORT_STRINGSORT: u32 = 0x0000_1000;

/// `GetStringType*` character classes.
pub(crate) const CT_CTYPE1: u32 = 0x0000_0001;
pub(crate) const CT_CTYPE2: u32 = 0x0000_0002;
pub(crate) const CT_CTYPE3: u32 = 0x0000_0004;

/// `GetLocaleInfo*` modifier bits.
pub(crate) const LOCALE_RETURN_NUMBER: u32 = 0x2000_0000;
pub(crate) const LOCALE_NOUSEROVERRIDE: u32 = 0x8000_0000;
pub(crate) const LOCALE_USE_CP_ACP: u32 = 0x4000_0000;

/// `IsValidLocale` selection flags.
pub(crate) const LCID_INSTALLED: u32 = 0x0000_0001;
pub(crate) const LCID_SUPPORTED: u32 = 0x0000_0002;

/// Whether a code-page number is one of the pages Xenora serves.
pub(crate) fn codepage_serves(number: u32) -> bool {
    crate::services::codepages::serves(number) || number == 0 || number == 1
}
