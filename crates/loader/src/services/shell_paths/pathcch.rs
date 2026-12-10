// SPDX-License-Identifier: GPL-3.0-or-later

//! The `PathCch*` functions, exported by `kernelbase.dll` and the
//! `api-ms-win-core-path-l1-1-0.dll` API set.
//!
//! These are the documented wide-character successors of the `Path*`
//! helpers: they take the output buffer capacity, report `HRESULT` codes
//! instead of a Win32 last error, accept the `\\?\` prefixes, and refuse to
//! write a path longer than `MAX_PATH` unless `PATHCCH_ALLOW_LONG_PATHS` asks
//! for it. The buffer-size decisions are Xenora's documented reading of the
//! public contracts, not claims about undocumented Windows behavior.

use crate::cpu::ExitReason;
use crate::runtime::ServiceContext;

use super::lexical;
use super::text::{self, Text, Unit};
use super::{
    E_INVALIDARG, MAX_PATH, PATHCCH_ALLOW_LONG_PATHS, PATHCCH_DO_NOT_NORMALIZE_SEGMENTS,
    PATHCCH_E_FILENAME_TOO_LONG, PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH,
    PATHCCH_ENSURE_TRAILING_SLASH, PATHCCH_MAX_CCH, S_FALSE, S_OK,
};

/// One string argument, distinguishing a null pointer from an over-long
/// string.
enum Argument<U> {
    Units(Vec<U>),
    Null,
    TooLong,
}

fn read_argument<U: Unit>(
    context: &ServiceContext<'_>,
    address: u64,
) -> Result<Argument<U>, ExitReason> {
    match text::read_text::<U>(context.memory, address, PATHCCH_MAX_CCH - 1) {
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

fn valid_capacity(capacity: u64) -> bool {
    capacity != 0 && capacity <= PATHCCH_MAX_CCH as u64
}

fn content_limit(flags: u32) -> usize {
    if flags & PATHCCH_ALLOW_LONG_PATHS != 0 {
        PATHCCH_MAX_CCH - 1
    } else {
        MAX_PATH - 1
    }
}

/// Places one computed path in the caller's buffer. Returns the `HRESULT` to
/// answer when the text does not fit, and `None` after a successful write.
fn place<U: Unit>(
    context: &mut ServiceContext<'_>,
    destination: u64,
    capacity: u64,
    units: &[U],
    flags: u32,
) -> Result<Option<i32>, ExitReason> {
    if units.len() > content_limit(flags) {
        return Ok(Some(PATHCCH_E_FILENAME_TOO_LONG as i32));
    }
    if units.len() + 1 > capacity as usize {
        return Ok(Some(E_INVALIDARG as i32));
    }
    write::<U>(context, destination, units)?;
    Ok(None)
}

fn write_pointer(
    context: &mut ServiceContext<'_>,
    address: u64,
    value: u64,
) -> Result<(), ExitReason> {
    if address == 0 {
        return Ok(());
    }
    context
        .memory
        .write_bytes(address, &value.to_le_bytes())
        .map_err(ExitReason::MemoryFault)
}

fn read_or_empty<U: Unit>(
    context: &ServiceContext<'_>,
    address: u64,
) -> Result<Result<Vec<U>, i32>, ExitReason> {
    match read_argument::<U>(context, address)? {
        Argument::Units(units) => Ok(Ok(units)),
        Argument::Null => Ok(Ok(Vec::new())),
        Argument::TooLong => Ok(Err(PATHCCH_E_FILENAME_TOO_LONG as i32)),
    }
}

/// `PathCchCombineEx`: joins a base path and a more specific path.
pub(crate) fn pathcch_combine_ex<U: Unit>(
    context: &mut ServiceContext<'_>,
    destination: u64,
    capacity: u64,
    base: u64,
    more: u64,
    flags: u32,
) -> Result<i32, ExitReason> {
    if destination == 0 || !valid_capacity(capacity) {
        return Ok(E_INVALIDARG as i32);
    }
    let base = match read_or_empty::<U>(context, base)? {
        Ok(units) => units,
        Err(code) => return Ok(code),
    };
    let more = match read_or_empty::<U>(context, more)? {
        Ok(units) => units,
        Err(code) => return Ok(code),
    };
    let mut result = lexical::combine(&base, &more);
    if result.is_empty() {
        result.push(U::from_byte(lexical::SEPARATOR));
    }
    if let Some(code) = place(context, destination, capacity, &result, flags)? {
        return Ok(code);
    }
    Ok(S_OK as i32)
}

/// `PathCchCombine`: the `MAX_PATH` form.
pub(crate) fn pathcch_combine<U: Unit>(
    context: &mut ServiceContext<'_>,
    destination: u64,
    capacity: u64,
    base: u64,
    more: u64,
) -> Result<i32, ExitReason> {
    pathcch_combine_ex::<U>(context, destination, capacity, base, more, 0)
}

/// `PathCchAppendEx`: appends a path to a path in the same buffer.
pub(crate) fn pathcch_append_ex<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    capacity: u64,
    more: u64,
    flags: u32,
) -> Result<i32, ExitReason> {
    if path == 0 || !valid_capacity(capacity) {
        return Ok(E_INVALIDARG as i32);
    }
    let base = match read_or_empty::<U>(context, path)? {
        Ok(units) => units,
        Err(code) => return Ok(code),
    };
    let more = match read_or_empty::<U>(context, more)? {
        Ok(units) => units,
        Err(code) => return Ok(code),
    };
    let mut result = lexical::combine(&base, &more);
    if result.is_empty() {
        result.push(U::from_byte(lexical::SEPARATOR));
    }
    if let Some(code) = place(context, path, capacity, &result, flags)? {
        return Ok(code);
    }
    Ok(S_OK as i32)
}

/// `PathCchAppend`: the `MAX_PATH` form.
pub(crate) fn pathcch_append<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    capacity: u64,
    more: u64,
) -> Result<i32, ExitReason> {
    pathcch_append_ex::<U>(context, path, capacity, more, 0)
}

/// `PathCchCanonicalizeEx`: removes `.` and `..` elements into a new buffer.
pub(crate) fn pathcch_canonicalize_ex<U: Unit>(
    context: &mut ServiceContext<'_>,
    destination: u64,
    capacity: u64,
    path: u64,
    flags: u32,
) -> Result<i32, ExitReason> {
    if destination == 0 || !valid_capacity(capacity) {
        return Ok(E_INVALIDARG as i32);
    }
    let path = match read_or_empty::<U>(context, path)? {
        Ok(units) => units,
        Err(code) => return Ok(code),
    };
    let normalize = flags & PATHCCH_DO_NOT_NORMALIZE_SEGMENTS == 0;
    let mut result = lexical::canonicalize_normalized(&path, normalize);
    if flags & PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH != 0 && !lexical::has_extended_prefix(&result)
    {
        let mut extended = text::from_ascii::<U>(b"\\\\?\\");
        extended.extend_from_slice(&result);
        result = extended;
    }
    if flags & PATHCCH_ENSURE_TRAILING_SLASH != 0 && !lexical::ends_with_separator(&result) {
        result.push(U::from_byte(lexical::SEPARATOR));
    }
    if let Some(code) = place(context, destination, capacity, &result, flags)? {
        return Ok(code);
    }
    Ok(S_OK as i32)
}

/// `PathCchCanonicalize`: the `MAX_PATH` form.
pub(crate) fn pathcch_canonicalize<U: Unit>(
    context: &mut ServiceContext<'_>,
    destination: u64,
    capacity: u64,
    path: u64,
) -> Result<i32, ExitReason> {
    pathcch_canonicalize_ex::<U>(context, destination, capacity, path, 0)
}

/// `PathCchRemoveFileSpec`: removes the last element and its separator.
pub(crate) fn pathcch_remove_file_spec<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    capacity: u64,
) -> Result<i32, ExitReason> {
    if path == 0 || !valid_capacity(capacity) {
        return Ok(E_INVALIDARG as i32);
    }
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => return Ok(E_INVALIDARG as i32),
        Argument::TooLong => return Ok(PATHCCH_E_FILENAME_TOO_LONG as i32),
    };
    let Some(result) = lexical::remove_file_spec(&units) else {
        return Ok(S_FALSE as i32);
    };
    if let Some(code) = place(context, path, capacity, &result, 0)? {
        return Ok(code);
    }
    Ok(S_OK as i32)
}

/// `PathCchAddBackslash`: appends one separator unless the path has one.
pub(crate) fn pathcch_add_backslash<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    capacity: u64,
) -> Result<i32, ExitReason> {
    if path == 0 || !valid_capacity(capacity) {
        return Ok(E_INVALIDARG as i32);
    }
    let mut units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => return Ok(E_INVALIDARG as i32),
        Argument::TooLong => return Ok(PATHCCH_E_FILENAME_TOO_LONG as i32),
    };
    if lexical::ends_with_separator(&units) {
        return Ok(S_FALSE as i32);
    }
    units.push(U::from_byte(lexical::SEPARATOR));
    if let Some(code) = place(context, path, capacity, &units, 0)? {
        return Ok(code);
    }
    Ok(S_OK as i32)
}

/// The shared body of `PathCchAddBackslashEx` and `PathCchRemoveBackslashEx`:
/// writes the optional end pointer and remaining count. `pszEnd` points at the
/// terminating null; `pcchRemaining` counts the characters left in the buffer
/// including that null.
fn write_end_outs(
    context: &mut ServiceContext<'_>,
    end_out: u64,
    remaining_out: u64,
    path: u64,
    capacity: u64,
    length: usize,
) -> Result<(), ExitReason> {
    let end = path + length as u64 * 2;
    write_pointer(context, end_out, end)?;
    write_pointer(
        context,
        remaining_out,
        capacity.saturating_sub(length as u64),
    )?;
    Ok(())
}

/// `PathCchAddBackslashEx`: the explicit-pointer form.
pub(crate) fn pathcch_add_backslash_ex<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    capacity: u64,
    end_out: u64,
    remaining_out: u64,
) -> Result<i32, ExitReason> {
    if path == 0 || !valid_capacity(capacity) {
        return Ok(E_INVALIDARG as i32);
    }
    let mut units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => return Ok(E_INVALIDARG as i32),
        Argument::TooLong => return Ok(PATHCCH_E_FILENAME_TOO_LONG as i32),
    };
    if lexical::ends_with_separator(&units) {
        write_end_outs(context, end_out, remaining_out, path, capacity, units.len())?;
        return Ok(S_FALSE as i32);
    }
    units.push(U::from_byte(lexical::SEPARATOR));
    if let Some(code) = place(context, path, capacity, &units, 0)? {
        return Ok(code);
    }
    write_end_outs(context, end_out, remaining_out, path, capacity, units.len())?;
    Ok(S_OK as i32)
}

/// `PathCchRemoveBackslash`: removes one trailing separator from a path.
pub(crate) fn pathcch_remove_backslash<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    capacity: u64,
) -> Result<i32, ExitReason> {
    if path == 0 || !valid_capacity(capacity) {
        return Ok(E_INVALIDARG as i32);
    }
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => return Ok(E_INVALIDARG as i32),
        Argument::TooLong => return Ok(PATHCCH_E_FILENAME_TOO_LONG as i32),
    };
    let Some(result) = lexical::remove_backslash(&units) else {
        return Ok(S_FALSE as i32);
    };
    write::<U>(context, path, &result)?;
    Ok(S_OK as i32)
}

/// `PathCchRemoveBackslashEx`: the explicit-pointer form.
pub(crate) fn pathcch_remove_backslash_ex<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    capacity: u64,
    end_out: u64,
    remaining_out: u64,
) -> Result<i32, ExitReason> {
    if path == 0 || !valid_capacity(capacity) {
        return Ok(E_INVALIDARG as i32);
    }
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => return Ok(E_INVALIDARG as i32),
        Argument::TooLong => return Ok(PATHCCH_E_FILENAME_TOO_LONG as i32),
    };
    match lexical::remove_backslash(&units) {
        Some(result) => {
            write::<U>(context, path, &result)?;
            write_end_outs(
                context,
                end_out,
                remaining_out,
                path,
                capacity,
                result.len(),
            )?;
            Ok(S_OK as i32)
        }
        None => {
            write_end_outs(context, end_out, remaining_out, path, capacity, units.len())?;
            Ok(S_FALSE as i32)
        }
    }
}

/// `PathCchFindExtension`: writes a pointer to the extension's dot, or to the
/// terminating null.
pub(crate) fn pathcch_find_extension<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    capacity: u64,
    extension_out: u64,
) -> Result<i32, ExitReason> {
    if !valid_capacity(capacity) || extension_out == 0 {
        return Ok(E_INVALIDARG as i32);
    }
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => return Ok(E_INVALIDARG as i32),
        Argument::TooLong => return Ok(PATHCCH_E_FILENAME_TOO_LONG as i32),
    };
    let extension = path + lexical::extension_start(&units) as u64 * 2;
    write_pointer(context, extension_out, extension)?;
    Ok(S_OK as i32)
}

/// `PathCchRenameExtension`: replaces the extension in place.
pub(crate) fn pathcch_rename_extension<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    capacity: u64,
    extension: u64,
) -> Result<i32, ExitReason> {
    if path == 0 || !valid_capacity(capacity) {
        return Ok(E_INVALIDARG as i32);
    }
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => return Ok(E_INVALIDARG as i32),
        Argument::TooLong => return Ok(PATHCCH_E_FILENAME_TOO_LONG as i32),
    };
    let extension = match read_argument::<U>(context, extension)? {
        Argument::Units(units) => units,
        Argument::Null => return Ok(E_INVALIDARG as i32),
        Argument::TooLong => return Ok(PATHCCH_E_FILENAME_TOO_LONG as i32),
    };
    let Some(result) = lexical::rename_extension(&units, &extension) else {
        return Ok(PATHCCH_E_FILENAME_TOO_LONG as i32);
    };
    if let Some(code) = place(context, path, capacity, &result, 0)? {
        return Ok(code);
    }
    Ok(S_OK as i32)
}

/// `PathCchSkipRoot`: writes the address of the first character after the
/// root.
pub(crate) fn pathcch_skip_root<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
    root_end_out: u64,
) -> Result<i32, ExitReason> {
    if path == 0 || root_end_out == 0 {
        return Ok(E_INVALIDARG as i32);
    }
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null => return Ok(E_INVALIDARG as i32),
        Argument::TooLong => return Ok(PATHCCH_E_FILENAME_TOO_LONG as i32),
    };
    let end = path + lexical::skip_root(&units) as u64 * 2;
    write_pointer(context, root_end_out, end)?;
    Ok(S_OK as i32)
}

/// `PathCchIsRoot`: whether the whole string is a volume root.
pub(crate) fn pathcch_is_root<U: Unit>(
    context: &mut ServiceContext<'_>,
    path: u64,
) -> Result<bool, ExitReason> {
    let units = match read_argument::<U>(context, path)? {
        Argument::Units(units) => units,
        Argument::Null | Argument::TooLong => return Ok(false),
    };
    Ok(lexical::is_root_any(&units))
}
