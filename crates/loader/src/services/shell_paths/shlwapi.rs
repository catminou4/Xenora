// SPDX-License-Identifier: GPL-3.0-or-later

//! The `shlwapi.dll` path and string helpers.
//!
//! The `Path*` helpers are textual: they append, trim and canonicalize the
//! guest's own string and never resolve it against a drive. Only
//! `PathFileExists` and `PathIsDirectory` probe the synthetic drives. The
//! `Str*` helpers compare and search guest strings; case folding is ASCII-only
//! and documented as a compatibility limit, never claimed to match Windows
//! locale-aware collation.

use crate::cpu::ExitReason;
use crate::runtime::ServiceContext;

use super::lexical;
use super::text::{self, Text, Unit};
use super::vfs::{self, Probe};
use super::{ERROR_FILENAME_EXCED_RANGE, ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER, MAX_PATH};

/// The strings the `Str*` helpers accept: they document no `MAX_PATH` bound,
/// so they read up to the longest string `PathCch` accepts.
const STRING_LIMIT: usize = super::PATHCCH_MAX_CCH - 1;

/// `STIF_SUPPORT_HEX`.
const STIF_SUPPORT_HEX: u32 = 0x0000_0001;

/// One string argument, distinguishing the two cases a pointer reader folds
/// together: a null pointer and an over-long string.
enum Argument<U> {
    Units(Vec<U>),
    Null,
    TooLong,
}

fn read_argument<U: Unit>(
    context: &ServiceContext<'_>,
    address: u64,
) -> Result<Argument<U>, ExitReason> {
    match text::read_text::<U>(context.memory, address, MAX_PATH - 1) {
        Ok(Text::Units(units)) => Ok(Argument::Units(units)),
        Ok(Text::Null) => Ok(Argument::Null),
        Ok(Text::TooLong) => Ok(Argument::TooLong),
        Err(error) => Err(ExitReason::MemoryFault(error)),
    }
}

fn read_string<U: Unit>(
    context: &ServiceContext<'_>,
    address: u64,
) -> Result<Argument<U>, ExitReason> {
    match text::read_text::<U>(context.memory, address, STRING_LIMIT) {
        Ok(Text::Units(units)) => Ok(Argument::Units(units)),
        Ok(Text::Null) => Ok(Argument::Null),
        Ok(Text::TooLong) => Ok(Argument::TooLong),
        Err(error) => Err(ExitReason::MemoryFault(error)),
    }
}

fn write<U: Unit>(
    context: &mut ServiceContext<'_>,
    address: u64,
    units: &[U],
) -> Result<(), ExitReason> {
    text::write_text::<U>(context.memory, address, units).map_err(ExitReason::MemoryFault)
}

/// `PathCombineA/W`: joins a directory and a file name into `MAX_PATH`.
pub(crate) fn path_combine<U: Unit>(
    context: &mut ServiceContext<'_>,
    destination: u64,
    directory: u64,
    file: u64,
) -> Result<u64, ExitReason> {
    if destination == 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let directory = read_argument::<U>(context, directory)?;
    let file = read_argument::<U>(context, file)?;
    let (base, more) = match (directory, file) {
        (Argument::TooLong, _) | (_, Argument::TooLong) => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, 0);
        }
        (Argument::Null, Argument::Null) => {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        (Argument::Null, Argument::Units(file)) => (Vec::new(), file),
        (Argument::Units(dir), Argument::Null) => (dir, Vec::new()),
        (Argument::Units(dir), Argument::Units(file)) => (dir, file),
    };
    let result = lexical::combine(&base, &more);
    if result.len() > MAX_PATH - 1 {
        return context
            .state
            .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, 0);
    }
    write::<U>(context, destination, &result)?;
    Ok(destination)
}

/// `PathAppendA/W`: appends a file name to a path that is also the output.
pub(crate) fn path_append<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    more: u64,
) -> Result<bool, ExitReason> {
    let base = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, false);
        }
    };
    let more = match read_argument::<U>(context, more)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, false);
        }
    };
    let result = lexical::combine(lexical::strip_leading_dots(&base), &more);
    if result.len() > MAX_PATH - 1 {
        return context
            .state
            .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, false);
    }
    write::<U>(context, path, &result)?;
    Ok(true)
}

/// `PathCanonicalizeA/W`: removes `.` and `..` elements within `MAX_PATH`.
pub(crate) fn path_canonicalize<U: Unit>(
    context: &mut ServiceContext<'_>,
    destination: u64,
    path: u64,
) -> Result<bool, ExitReason> {
    if destination == 0 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let path = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, false);
        }
    };
    let result = lexical::canonicalize(&path, false);
    if result.len() > MAX_PATH - 1 {
        return context
            .state
            .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, false);
    }
    write::<U>(context, destination, &result)?;
    Ok(true)
}

/// `PathAddBackslashA/W`: appends one separator if the path lacks one, and
/// answers the address of the terminating null.
pub(crate) fn path_add_backslash<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<u64, ExitReason> {
    let mut units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, 0);
        }
    };
    if units.is_empty() || !lexical::ends_with_separator(&units) {
        units.push(U::from_byte(lexical::SEPARATOR));
    }
    if units.len() > MAX_PATH - 1 {
        return context
            .state
            .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, 0);
    }
    write::<U>(context, path, &units)?;
    Ok(text::unit_address::<U>(path, units.len()))
}

/// `PathRemoveBackslashA/W`: removes one trailing separator unless the whole
/// string is a root, and answers a pointer into the string.
pub(crate) fn path_remove_backslash<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<u64, ExitReason> {
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, 0);
        }
    };
    match lexical::remove_backslash(&units) {
        Some(result) => {
            write::<U>(context, path, &result)?;
            Ok(text::unit_address::<U>(path, result.len()))
        }
        None => Ok(text::unit_address::<U>(path, units.len().saturating_sub(1))),
    }
}

/// `PathRemoveFileSpecA/W`: removes the file name and its leading separator.
pub(crate) fn path_remove_file_spec<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<bool, ExitReason> {
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, false);
        }
    };
    match lexical::remove_file_spec(&units) {
        Some(result) => {
            write::<U>(context, path, &result)?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// `PathStripPathA/W`: keeps only the file name in place.
pub(crate) fn path_strip_path<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<(), ExitReason> {
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null | Argument::TooLong => return Ok(()),
    };
    let start = lexical::file_name_start(&units);
    if start > 0 {
        write::<U>(context, path, &units[start..])?;
    }
    Ok(())
}

/// `PathRemoveExtensionA/W`: removes the extension in place.
pub(crate) fn path_remove_extension<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<(), ExitReason> {
    let mut units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null | Argument::TooLong => return Ok(()),
    };
    units.truncate(lexical::extension_start(&units));
    write::<U>(context, path, &units)
}

/// `PathFindFileNameA/W`: the address of the file name inside the path.
pub(crate) fn path_find_file_name<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<u64, ExitReason> {
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, 0);
        }
    };
    Ok(text::unit_address::<U>(
        path,
        lexical::file_name_start(&units),
    ))
}

/// `PathFindExtensionA/W`: the address of the extension's dot, or of the
/// terminating null when the name has no valid extension.
pub(crate) fn path_find_extension<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<u64, ExitReason> {
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, 0);
        }
    };
    Ok(text::unit_address::<U>(
        path,
        lexical::extension_start(&units),
    ))
}

/// `PathRenameExtensionA/W`: replaces the extension in place.
pub(crate) fn path_rename_extension<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    extension: u64,
) -> Result<bool, ExitReason> {
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, false);
        }
    };
    let extension = match read_argument::<U>(context, extension)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, false);
        }
    };
    let Some(result) = lexical::rename_extension(&units, &extension) else {
        return context
            .state
            .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, false);
    };
    write::<U>(context, path, &result)?;
    Ok(true)
}

/// `PathIsRelativeA/W`: whether the path lacks a drive prefix or leading
/// separator.
pub(crate) fn path_is_relative<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<bool, ExitReason> {
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, false);
        }
    };
    Ok(!(units
        .first()
        .is_some_and(|unit| lexical::is_separator(*unit))
        || lexical::is_drive_prefix(&units)))
}

/// `PathIsRootA/W`: whether the whole string is a documented volume root.
pub(crate) fn path_is_root<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<bool, ExitReason> {
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => {
            return context
                .state
                .fail(context.teb, ERROR_INVALID_PARAMETER, false);
        }
        Argument::TooLong => {
            return context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, false);
        }
    };
    Ok(lexical::is_root_legacy(&units))
}

/// `PathFileExistsA/W`: whether the path names an object in the synthetic
/// drives. A missing object reports its documented error.
pub(crate) fn path_file_exists<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<bool, ExitReason> {
    let probe = vfs::probe::<U>(context, path).map_err(ExitReason::MemoryFault)?;
    match probe {
        Probe::File | Probe::Directory => Ok(true),
        Probe::Missing(code) => context.state.fail(context.teb, code, false),
        Probe::Invalid => context.state.fail(context.teb, ERROR_INVALID_NAME, false),
    }
}

/// `PathIsDirectoryA/W`: whether the path names a directory in the synthetic
/// drives. An existing file is an ordinary false answer without an error.
pub(crate) fn path_is_directory<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<bool, ExitReason> {
    let probe = vfs::probe::<U>(context, path).map_err(ExitReason::MemoryFault)?;
    match probe {
        Probe::Directory => Ok(true),
        Probe::File => Ok(false),
        Probe::Missing(code) => context.state.fail(context.teb, code, false),
        Probe::Invalid => context.state.fail(context.teb, ERROR_INVALID_NAME, false),
    }
}

/// `StrCmpICA/W`: case-insensitive, ASCII-folded string comparison.
pub(crate) fn str_cmp_ic<U: Unit>(
    context: &mut ServiceContext<'_>,
    first: u64,
    second: u64,
) -> Result<i32, ExitReason> {
    let Some((first, second)) = read_pair::<U>(context, first, second)? else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    Ok(compare_folded(&first, &second, None))
}

/// `StrCmpNICA/W`: the same comparison over at most `count` characters.
pub(crate) fn str_cmp_nic<U: Unit>(
    context: &mut ServiceContext<'_>,
    first: u64,
    second: u64,
    count: u32,
) -> Result<i32, ExitReason> {
    let Some((first, second)) = read_pair::<U>(context, first, second)? else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    Ok(compare_folded(&first, &second, Some(count as usize)))
}

/// A pair of guest strings, or `None` when either is null or too long.
type StringPair<U> = Option<(Vec<U>, Vec<U>)>;

fn read_pair<U: Unit>(
    context: &ServiceContext<'_>,
    first: u64,
    second: u64,
) -> Result<StringPair<U>, ExitReason> {
    let first = match read_string::<U>(context, first)? {
        Argument::Units(units) => units,
        Argument::Null | Argument::TooLong => return Ok(None),
    };
    let second = match read_string::<U>(context, second)? {
        Argument::Units(units) => units,
        Argument::Null | Argument::TooLong => return Ok(None),
    };
    Ok(Some((first, second)))
}

fn compare_folded<U: Unit>(first: &[U], second: &[U], limit: Option<usize>) -> i32 {
    let bound = limit.unwrap_or(usize::MAX);
    let compared = first.len().min(second.len()).min(bound);
    for index in 0..compared {
        let left = text::ascii_lower(first[index]).as_char() as i32;
        let right = text::ascii_lower(second[index]).as_char() as i32;
        if left != right {
            return left - right;
        }
    }
    if compared == bound && (first.len() > compared || second.len() > compared) {
        return 0;
    }
    match first.len().cmp(&second.len()) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Greater => 1,
        std::cmp::Ordering::Equal => 0,
    }
}

fn find_units<U: Unit>(haystack: &[U], needle: &[U], fold: bool) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    (0..=haystack.len() - needle.len()).find(|&start| {
        needle.iter().enumerate().all(|(index, unit)| {
            let candidate = haystack[start + index];
            if fold {
                text::eq_ignore_case(candidate, *unit)
            } else {
                candidate == *unit
            }
        })
    })
}

/// `StrStrA/W`: the first occurrence of a substring.
pub(crate) fn str_str<U: Unit>(
    context: &mut ServiceContext<'_>,
    first: u64,
    search: u64,
) -> Result<u64, ExitReason> {
    let Some((haystack, needle)) = read_pair::<U>(context, first, search)? else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    Ok(match find_units(&haystack, &needle, false) {
        Some(index) => text::unit_address::<U>(first, index),
        None => 0,
    })
}

/// `StrStrIA/W`: the first case-insensitive occurrence of a substring.
pub(crate) fn str_str_i<U: Unit>(
    context: &mut ServiceContext<'_>,
    first: u64,
    search: u64,
) -> Result<u64, ExitReason> {
    let Some((haystack, needle)) = read_pair::<U>(context, first, search)? else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    Ok(match find_units(&haystack, &needle, true) {
        Some(index) => text::unit_address::<U>(first, index),
        None => 0,
    })
}

fn find_unit<U: Unit>(text_units: &[U], target: U, fold: bool) -> Option<usize> {
    text_units.iter().position(|unit| {
        if fold {
            text::eq_ignore_case(*unit, target)
        } else {
            *unit == target
        }
    })
}

/// `StrChrA/W`: the first occurrence of one character.
pub(crate) fn str_chr<U: Unit>(
    context: &mut ServiceContext<'_>,
    text_address: u64,
    character: u32,
) -> Result<u64, ExitReason> {
    let units = read_search_string::<U>(context, text_address)?;
    Ok(match find_unit(&units, U::from_match(character), false) {
        Some(index) => text::unit_address::<U>(text_address, index),
        None => 0,
    })
}

/// `StrChrIA/W`: the first case-insensitive occurrence of one character.
pub(crate) fn str_chr_i<U: Unit>(
    context: &mut ServiceContext<'_>,
    text_address: u64,
    character: u32,
) -> Result<u64, ExitReason> {
    let units = read_search_string::<U>(context, text_address)?;
    Ok(match find_unit(&units, U::from_match(character), true) {
        Some(index) => text::unit_address::<U>(text_address, index),
        None => 0,
    })
}

/// `StrPBrkA/W`: the first character of the string that also appears in the
/// match set.
pub(crate) fn str_pbrk<U: Unit>(
    context: &mut ServiceContext<'_>,
    text_address: u64,
    set_address: u64,
) -> Result<u64, ExitReason> {
    let units = read_search_string::<U>(context, text_address)?;
    let set = read_search_string::<U>(context, set_address)?;
    Ok(
        match units
            .iter()
            .position(|unit| set.iter().any(|candidate| candidate == unit))
        {
            Some(index) => text::unit_address::<U>(text_address, index),
            None => 0,
        },
    )
}

fn read_search_string<U: Unit>(
    context: &ServiceContext<'_>,
    address: u64,
) -> Result<Vec<U>, ExitReason> {
    match read_string::<U>(context, address)? {
        Argument::Units(units) => Ok(units),
        Argument::Null => context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, Vec::new()),
        Argument::TooLong => {
            context
                .state
                .fail(context.teb, ERROR_FILENAME_EXCED_RANGE, Vec::new())
        }
    }
}

/// Parses the leading integer of `units`, as `StrToIntEx` documents:
/// whitespace and an optional sign, decimal by default and `0x` hexadecimal
/// only when the flags ask, and a non-digit ends the number. Out-of-range
/// digits wrap, matching the documented 32-bit truncation.
fn parse_integer<U: Unit>(units: &[U], allow_hex: bool) -> Option<(u64, bool, bool)> {
    let mut index = 0;
    while index < units.len() && text::is_space(units[index]) {
        index += 1;
    }
    let mut negative = false;
    match units.get(index).and_then(|unit| unit.as_byte()) {
        Some(b'-') => {
            negative = true;
            index += 1;
        }
        Some(b'+') => index += 1,
        _ => {}
    }
    let mut radix = 10u64;
    let mut hex = false;
    if allow_hex
        && index + 1 < units.len()
        && units[index].as_byte() == Some(b'0')
        && matches!(units[index + 1].as_byte(), Some(b'x') | Some(b'X'))
    {
        radix = 16;
        hex = true;
        index += 2;
    }
    let mut value = 0u64;
    let mut digits = 0usize;
    while index < units.len() {
        let digit = if radix == 16 {
            text::hex_value(units[index])
        } else {
            text::digit_value(units[index])
        };
        let Some(digit) = digit else { break };
        value = value.wrapping_mul(radix).wrapping_add(u64::from(digit));
        digits += 1;
        index += 1;
    }
    (digits > 0).then_some((value, negative, hex))
}

/// `StrToIntA/W`: a decimal integer, or 0 when the string is not one.
pub(crate) fn str_to_int<U: Unit>(
    context: &mut ServiceContext<'_>,
    text_address: u64,
) -> Result<i32, ExitReason> {
    let units = match read_string::<U>(context, text_address)? {
        Argument::Units(units) => units,
        Argument::Null | Argument::TooLong => return Ok(0),
    };
    let Some((value, negative, _)) = parse_integer(&units, false) else {
        return Ok(0);
    };
    let value = if negative {
        (value as u32).wrapping_neg()
    } else {
        value as u32
    };
    Ok(value as i32)
}

/// `StrToIntExA/W`: a decimal or, with `STIF_SUPPORT_HEX`, hexadecimal
/// 32-bit integer.
pub(crate) fn str_to_int_ex<U: Unit>(
    context: &mut ServiceContext<'_>,
    text_address: u64,
    flags: u32,
    result: u64,
) -> Result<bool, ExitReason> {
    if result == 0 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let units = match read_string::<U>(context, text_address)? {
        Argument::Units(units) => units,
        Argument::Null | Argument::TooLong => return Ok(false),
    };
    let Some((value, negative, hex)) = parse_integer(&units, flags & STIF_SUPPORT_HEX != 0) else {
        return Ok(false);
    };
    // A hexadecimal literal is unsigned; its sign is ignored as documented.
    let value = if negative && !hex {
        (value as u32).wrapping_neg()
    } else {
        value as u32
    };
    context
        .memory
        .write_bytes(result, &value.to_le_bytes())
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}

/// `StrToInt64ExA/W`: the 64-bit form.
pub(crate) fn str_to_int64_ex<U: Unit>(
    context: &mut ServiceContext<'_>,
    text_address: u64,
    flags: u32,
    result: u64,
) -> Result<bool, ExitReason> {
    if result == 0 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let units = match read_string::<U>(context, text_address)? {
        Argument::Units(units) => units,
        Argument::Null | Argument::TooLong => return Ok(false),
    };
    let Some((value, negative, hex)) = parse_integer(&units, flags & STIF_SUPPORT_HEX != 0) else {
        return Ok(false);
    };
    let value = if negative && !hex {
        value.wrapping_neg()
    } else {
        value
    };
    context
        .memory
        .write_bytes(result, &value.to_le_bytes())
        .map_err(ExitReason::MemoryFault)?;
    Ok(true)
}
