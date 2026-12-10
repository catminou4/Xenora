// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest-facing adapters for the NLS engine. Each function is registered by
//! `runtime/services.txt`; the generated adapter has already read the typed
//! arguments from the Win64 register/stack positions.
//!
//! The return conventions follow the reference pages: a formatted string
//! counts its terminating null and a capacity of zero is a size query; a
//! too-small or null buffer fails with `ERROR_INSUFFICIENT_BUFFER`; an
//! unknown locale, calendar or picture fails with `ERROR_INVALID_PARAMETER`;
//! an unknown flag with `ERROR_INVALID_FLAGS`.

use super::collate;
use super::format::{self, CurrencyFormat, NumberFormat};
use super::geo;
use super::normaliz;
use super::timezone::{self, SystemTime};
use super::{
    ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_FLAGS, ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER,
    ERROR_NO_MORE_ITEMS, ERROR_NO_UNICODE_TRANSLATION, ERROR_SUCCESS, LCID_INSTALLED,
    LCID_SUPPORTED, LOCALE_NOUSEROVERRIDE, LOCALE_RETURN_NUMBER, LOCALE_USE_CP_ACP,
    TIME_ZONE_ID_UNKNOWN,
};
use crate::cpu::ExitReason;
use crate::imports::{CallbackStart, CallbackStep, CallbackTask};
use crate::memory::GuestMemory;
use crate::runtime::ServiceContext;
use crate::services::ServicesState;
use crate::services::locale::{self, InfoValue, LocaleData};
use std::sync::Arc;

type Outcome<T> = Result<T, ExitReason>;

fn read_wide(memory: &GuestMemory, address: u64, limit: usize) -> Result<Vec<u16>, ExitReason> {
    super::read_wide_terminated(memory, address, limit)
}

fn read_units(memory: &GuestMemory, address: u64, count: i32) -> Result<Vec<u16>, ExitReason> {
    super::read_wide_counted(memory, address, count)
}

fn read_wide_text(memory: &GuestMemory, address: u64) -> Result<String, ExitReason> {
    let units = read_wide(memory, address, 4096)?;
    Ok(String::from_utf16_lossy(&units))
}

fn read_narrow_text(memory: &GuestMemory, address: u64) -> Result<String, ExitReason> {
    Ok(String::from_utf16_lossy(&read_narrow_units(
        memory, address, -1,
    )?))
}

/// Read an ANSI (UTF-8 here) source string under `cchSrc`: exactly `count`
/// bytes when it is non-negative, otherwise through the terminating NUL. The
/// caller decides whether the `-1` terminator joins the result.
fn read_narrow_units(
    memory: &GuestMemory,
    address: u64,
    count: i32,
) -> Result<Vec<u16>, ExitReason> {
    if address == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = Vec::new();
    if count < 0 {
        for index in 0..4096u64 {
            let byte = memory
                .read_u8(address + index)
                .map_err(ExitReason::MemoryFault)?;
            if byte == 0 {
                break;
            }
            bytes.push(byte);
        }
    } else {
        for index in 0..count as u64 {
            bytes.push(
                memory
                    .read_u8(address + index)
                    .map_err(ExitReason::MemoryFault)?,
            );
        }
    }
    Ok(String::from_utf8_lossy(&bytes).encode_utf16().collect())
}

fn locale_by_name_result(
    memory: &GuestMemory,
    address: u64,
) -> Result<Option<&'static LocaleData>, ExitReason> {
    if address == 0 {
        return Ok(Some(locale::default_locale()));
    }
    let text = read_wide_text(memory, address)?;
    if text.is_empty() {
        return Ok(Some(locale::default_locale()));
    }
    Ok(locale::by_name(&text))
}

fn locale_from_lcid(lcid: u32) -> Option<&'static LocaleData> {
    locale::by_lcid(lcid)
}

fn write_units(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    buffer: u64,
    capacity: u32,
    text: &[u16],
    terminate: bool,
) -> Outcome<u32> {
    let required = text.len() + usize::from(terminate);
    let Ok(required) = u32::try_from(required) else {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    };
    if capacity == 0 {
        return Ok(required);
    }
    if buffer == 0 || capacity < required {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    }
    for (index, unit) in text
        .iter()
        .copied()
        .chain(terminate.then_some(0))
        .enumerate()
    {
        let at = buffer
            .checked_add(index as u64 * 2)
            .ok_or(ExitReason::MemoryFault(
                crate::memory::MemoryError::Overflow,
            ))?;
        memory
            .write_u16(at, unit)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(required)
}

fn write_bytes(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    buffer: u64,
    capacity: u32,
    text: &[u8],
    terminate: bool,
) -> Outcome<u32> {
    let required = text.len() + usize::from(terminate);
    let Ok(required) = u32::try_from(required) else {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    };
    if capacity == 0 {
        return Ok(required);
    }
    if buffer == 0 || capacity < required {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    }
    memory
        .write_bytes(buffer, text)
        .map_err(ExitReason::MemoryFault)?;
    if terminate {
        memory
            .write_u8(buffer + text.len() as u64, 0)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(required)
}

fn write_text_wide(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    buffer: u64,
    capacity: u32,
    text: &str,
) -> Outcome<u32> {
    let units = super::wide(text);
    write_units(state, teb, memory, buffer, capacity, &units, true)
}

fn write_text_narrow(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    buffer: u64,
    capacity: u32,
    text: &str,
) -> Outcome<u32> {
    write_bytes(state, teb, memory, buffer, capacity, text.as_bytes(), true)
}

fn now_local(state: &ServicesState) -> SystemTime {
    let utc = timezone::current_utc(state);
    let Some(seconds) = timezone::system_time_seconds(utc) else {
        return utc;
    };
    let zone = state.nls.lock().expect("NLS state").time_zone.clone();
    let local = zone.to_local_seconds(seconds).0;
    timezone::system_time_from_seconds(local).unwrap_or(utc)
}

// ---- timezone -----------------------------------------------------------

pub(crate) fn get_time_zone_information(
    context: &mut ServiceContext<'_>,
    output: u64,
) -> Outcome<u32> {
    if output == 0 {
        return context.state.fail(
            context.teb,
            ERROR_INVALID_PARAMETER,
            super::TIME_ZONE_ID_INVALID,
        );
    }
    let zone = context
        .state
        .nls
        .lock()
        .expect("NLS state")
        .time_zone
        .clone();
    timezone::write_zone(context.memory, output, &zone)
        .map_err(|_| ExitReason::MemoryFault(crate::memory::MemoryError::Overflow))?;
    let now = timezone::current_utc(context.state);
    let state = timezone::system_time_seconds(now)
        .map(|seconds| zone.state_at(seconds))
        .unwrap_or(TIME_ZONE_ID_UNKNOWN);
    Ok(state)
}

pub(crate) fn set_time_zone_information(
    context: &mut ServiceContext<'_>,
    info: u64,
) -> Outcome<bool> {
    if info == 0 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let mut zone = timezone::read_zone(context.memory, info, false)?;
    if !timezone::validate_zone(&zone) {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    zone.key_name = timezone::zone_by_key(&zone.standard_name)
        .map(|known| known.key_name)
        .unwrap_or_default();
    context.state.nls.lock().expect("NLS state").time_zone = zone;
    Ok(true)
}

pub(crate) fn get_dynamic_time_zone_information(
    context: &mut ServiceContext<'_>,
    output: u64,
) -> Outcome<u32> {
    if output == 0 {
        return context.state.fail(
            context.teb,
            ERROR_INVALID_PARAMETER,
            super::TIME_ZONE_ID_INVALID,
        );
    }
    let zone = context
        .state
        .nls
        .lock()
        .expect("NLS state")
        .time_zone
        .clone();
    timezone::write_dynamic_zone(context.memory, output, &zone)?;
    let now = timezone::current_utc(context.state);
    Ok(timezone::system_time_seconds(now)
        .map(|seconds| zone.state_at(seconds))
        .unwrap_or(TIME_ZONE_ID_UNKNOWN))
}

pub(crate) fn set_dynamic_time_zone_information(
    context: &mut ServiceContext<'_>,
    info: u64,
) -> Outcome<bool> {
    if info == 0 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let mut zone = timezone::read_zone(context.memory, info, true)?;
    if !timezone::validate_zone(&zone) {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    if !zone.key_name.is_empty()
        && let Some(known) = timezone::zone_by_key(&zone.key_name)
    {
        let disabled = zone.daylight_disabled;
        zone = known;
        zone.daylight_disabled = disabled;
    }
    context.state.nls.lock().expect("NLS state").time_zone = zone;
    Ok(true)
}

pub(crate) fn get_time_zone_information_for_year(
    context: &mut ServiceContext<'_>,
    year: u32,
    info: u64,
    output: u64,
) -> Outcome<bool> {
    let year = year as u16;
    if output == 0 || !(1601..=9999).contains(&year) {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    // The information argument is a `DYNAMIC_TIME_ZONE_INFORMATION`: the
    // header names a zone by key, and an empty key selects the session zone.
    let zone = if info == 0 {
        context
            .state
            .nls
            .lock()
            .expect("NLS state")
            .time_zone
            .clone()
    } else {
        let dynamic = timezone::read_zone(context.memory, info, true)?;
        if dynamic.key_name.is_empty() {
            context
                .state
                .nls
                .lock()
                .expect("NLS state")
                .time_zone
                .clone()
        } else {
            let Some(mut known) = timezone::zone_by_key(&dynamic.key_name) else {
                return context
                    .state
                    .fail(context.teb, ERROR_INVALID_PARAMETER, false);
            };
            known.daylight_disabled = dynamic.daylight_disabled;
            known
        }
    };
    let Some(zone) = zone.for_year(year) else {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    };
    timezone::write_zone(context.memory, output, &zone)?;
    Ok(true)
}

pub(crate) fn enum_dynamic_time_zone_information(
    context: &mut ServiceContext<'_>,
    index: u32,
    output: u64,
) -> Outcome<u32> {
    if output == 0 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_ITEMS);
    }
    let Some(entry) = timezone::ZONES.get(index as usize) else {
        return Ok(ERROR_NO_MORE_ITEMS);
    };
    let zone = (entry.zone)();
    timezone::write_dynamic_zone(context.memory, output, &zone)?;
    Ok(ERROR_SUCCESS)
}

pub(crate) fn get_dynamic_time_zone_information_effective_years(
    context: &mut ServiceContext<'_>,
    info: u64,
    first: u64,
    last: u64,
) -> Outcome<u32> {
    if info == 0 || first == 0 || last == 0 {
        return context.state.fail(
            context.teb,
            ERROR_INVALID_PARAMETER,
            ERROR_INVALID_PARAMETER,
        );
    }
    let zone = timezone::read_zone(context.memory, info, true)?;
    if !timezone::validate_zone(&zone) {
        return context.state.fail(
            context.teb,
            ERROR_INVALID_PARAMETER,
            ERROR_INVALID_PARAMETER,
        );
    }
    context
        .memory
        .write_u32(first, 1601)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_u32(last, 9999)
        .map_err(ExitReason::MemoryFault)?;
    Ok(ERROR_SUCCESS)
}

pub(crate) fn system_time_to_tz_specific_local_time(
    context: &mut ServiceContext<'_>,
    info: u64,
    universal: u64,
    local: u64,
) -> Outcome<bool> {
    system_time_to_tz_specific_local_time_impl(context, info, universal, local, false)
}

pub(crate) fn system_time_to_tz_specific_local_time_ex(
    context: &mut ServiceContext<'_>,
    info: u64,
    universal: u64,
    local: u64,
) -> Outcome<bool> {
    system_time_to_tz_specific_local_time_impl(context, info, universal, local, true)
}

fn system_time_to_tz_specific_local_time_impl(
    context: &mut ServiceContext<'_>,
    info: u64,
    universal: u64,
    local: u64,
    dynamic: bool,
) -> Outcome<bool> {
    if universal == 0 || local == 0 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let zone = if info == 0 {
        context
            .state
            .nls
            .lock()
            .expect("NLS state")
            .time_zone
            .clone()
    } else {
        timezone::read_zone(context.memory, info, dynamic)?
    };
    if !timezone::validate_zone(&zone) {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let utc = SystemTime::read(context.memory, universal)?;
    let Some(seconds) = timezone::system_time_seconds(utc) else {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    };
    let (local_seconds, _) = zone.to_local_seconds(seconds);
    let Some(local_time) = timezone::system_time_from_seconds(local_seconds) else {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    };
    local_time.write(context.memory, local)?;
    Ok(true)
}

pub(crate) fn tz_specific_local_time_to_system_time(
    context: &mut ServiceContext<'_>,
    info: u64,
    local: u64,
    universal: u64,
) -> Outcome<bool> {
    tz_specific_local_time_to_system_time_impl(context, info, local, universal, false)
}

pub(crate) fn tz_specific_local_time_to_system_time_ex(
    context: &mut ServiceContext<'_>,
    info: u64,
    local: u64,
    universal: u64,
) -> Outcome<bool> {
    tz_specific_local_time_to_system_time_impl(context, info, local, universal, true)
}

fn tz_specific_local_time_to_system_time_impl(
    context: &mut ServiceContext<'_>,
    info: u64,
    local: u64,
    universal: u64,
    dynamic: bool,
) -> Outcome<bool> {
    if local == 0 || universal == 0 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let zone = if info == 0 {
        context
            .state
            .nls
            .lock()
            .expect("NLS state")
            .time_zone
            .clone()
    } else {
        timezone::read_zone(context.memory, info, dynamic)?
    };
    if !timezone::validate_zone(&zone) {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let local_time = SystemTime::read(context.memory, local)?;
    let Some(seconds) = timezone::system_time_seconds(local_time) else {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    };
    let Some(utc_seconds) = zone.to_utc_seconds(seconds) else {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    };
    let Some(utc) = timezone::system_time_from_seconds(utc_seconds) else {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    };
    utc.write(context.memory, universal)?;
    Ok(true)
}

pub(crate) fn file_time_to_local_file_time(
    context: &mut ServiceContext<'_>,
    input: u64,
    output: u64,
) -> Outcome<u32> {
    if input == 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let raw = context
        .memory
        .read_u64(input)
        .map_err(ExitReason::MemoryFault)?;
    let Some(seconds) = timezone::filetime_seconds(raw) else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    let zone = context
        .state
        .nls
        .lock()
        .expect("NLS state")
        .time_zone
        .clone();
    let (local_seconds, _) = zone.to_local_seconds(seconds);
    // A timezone bias is a whole number of minutes, so subtracting it in
    // 100-nanosecond ticks preserves the sub-second part of the FILETIME.
    let bias_ticks = i128::from(seconds - local_seconds) * 10_000_000;
    let Some(local) = u64::try_from(i128::from(raw) - bias_ticks).ok() else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    if output != 0 {
        context
            .memory
            .write_u64(output, local)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(1)
}
// ---- date, time, duration ----------------------------------------------

fn read_picture(
    memory: &GuestMemory,
    address: u64,
    narrow: bool,
) -> Result<Option<Vec<u16>>, ExitReason> {
    if address == 0 {
        return Ok(None);
    }
    if narrow {
        let text = read_narrow_text(memory, address)?;
        Ok(Some(text.encode_utf16().collect()))
    } else {
        Ok(Some(read_wide(memory, address, 4096)?))
    }
}

fn date_locale(
    memory: &GuestMemory,
    locale_address: u64,
) -> Result<Option<&'static LocaleData>, ExitReason> {
    locale_by_name_result(memory, locale_address)
}

fn calendar_text(memory: &GuestMemory, address: u64) -> Result<Option<String>, ExitReason> {
    if address == 0 {
        return Ok(None);
    }
    Ok(Some(read_wide_text(memory, address)?))
}

#[allow(clippy::too_many_arguments)]
fn date_common(
    context: &mut ServiceContext<'_>,
    locale: Option<&'static LocaleData>,
    flags: u32,
    time_pointer: u64,
    picture_pointer: u64,
    buffer: u64,
    capacity: i32,
    calendar: Option<&str>,
    narrow_picture: bool,
    narrow_output: bool,
) -> Outcome<i32> {
    let Some(locale) = locale else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    if capacity < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let time = if time_pointer == 0 {
        now_local(context.state)
    } else {
        SystemTime::read(context.memory, time_pointer)?
    };
    let picture = read_picture(context.memory, picture_pointer, narrow_picture)?;
    let text = match format::date_text(locale, flags, time, picture.as_deref(), calendar) {
        Ok(text) => text,
        Err(error) => return context.state.fail(context.teb, error, 0),
    };
    let count = if narrow_output {
        let bytes: Vec<u8> = String::from_utf16_lossy(&text).into_bytes();
        write_bytes(
            context.state,
            context.teb,
            context.memory,
            buffer,
            capacity as u32,
            &bytes,
            true,
        )?
    } else {
        write_units(
            context.state,
            context.teb,
            context.memory,
            buffer,
            capacity as u32,
            &text,
            true,
        )?
    };
    Ok(count as i32)
}

pub(crate) fn get_date_format_a(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    time: u64,
    picture: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    let locale = locale_from_lcid(lcid);
    date_common(
        context, locale, flags, time, picture, buffer, capacity, None, true, true,
    )
}

pub(crate) fn get_date_format_w(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    time: u64,
    picture: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    let locale = locale_from_lcid(lcid);
    date_common(
        context, locale, flags, time, picture, buffer, capacity, None, false, false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn date_format_ex(
    context: &mut ServiceContext<'_>,
    locale: u64,
    flags: u32,
    time: u64,
    picture: u64,
    buffer: u64,
    capacity: i32,
    calendar: u64,
) -> Outcome<i32> {
    let locale = match date_locale(context.memory, locale)? {
        Some(locale) => Some(locale),
        None => return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0),
    };
    let calendar = calendar_text(context.memory, calendar)?;
    date_common(
        context,
        locale,
        flags,
        time,
        picture,
        buffer,
        capacity,
        calendar.as_deref(),
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn time_common(
    context: &mut ServiceContext<'_>,
    locale: Option<&'static LocaleData>,
    flags: u32,
    time_pointer: u64,
    picture_pointer: u64,
    buffer: u64,
    capacity: i32,
    narrow_picture: bool,
    narrow_output: bool,
) -> Outcome<i32> {
    let Some(locale) = locale else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    if capacity < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let time = if time_pointer == 0 {
        now_local(context.state)
    } else {
        SystemTime::read(context.memory, time_pointer)?
    };
    let picture = read_picture(context.memory, picture_pointer, narrow_picture)?;
    let text = match format::time_text(locale, flags, time, picture.as_deref()) {
        Ok(text) => text,
        Err(error) => return context.state.fail(context.teb, error, 0),
    };
    let count = if narrow_output {
        let bytes: Vec<u8> = String::from_utf16_lossy(&text).into_bytes();
        write_bytes(
            context.state,
            context.teb,
            context.memory,
            buffer,
            capacity as u32,
            &bytes,
            true,
        )?
    } else {
        write_units(
            context.state,
            context.teb,
            context.memory,
            buffer,
            capacity as u32,
            &text,
            true,
        )?
    };
    Ok(count as i32)
}

pub(crate) fn get_time_format_a(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    time: u64,
    picture: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    let locale = locale_from_lcid(lcid);
    time_common(
        context, locale, flags, time, picture, buffer, capacity, true, true,
    )
}

pub(crate) fn get_time_format_w(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    time: u64,
    picture: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    let locale = locale_from_lcid(lcid);
    time_common(
        context, locale, flags, time, picture, buffer, capacity, false, false,
    )
}

pub(crate) fn time_format_ex(
    context: &mut ServiceContext<'_>,
    locale: u64,
    flags: u32,
    time: u64,
    picture: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    let locale = match date_locale(context.memory, locale)? {
        Some(locale) => Some(locale),
        None => return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0),
    };
    time_common(
        context, locale, flags, time, picture, buffer, capacity, false, false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn get_duration_format_ex(
    context: &mut ServiceContext<'_>,
    locale: u64,
    flags: u32,
    duration: u64,
    ticks: u64,
    picture: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    if capacity < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    if !custom_format_flags_valid(flags, picture) {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, 0);
    }
    let Some(locale) = date_locale(context.memory, locale)? else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    let ticks = if duration != 0 {
        let value = SystemTime::read(context.memory, duration)?;
        let Some(seconds) =
            (u64::from(value.hour) * 3600 + u64::from(value.minute) * 60 + u64::from(value.second))
                .checked_mul(10_000_000)
                .and_then(|base| base.checked_add(u64::from(value.millisecond) * 10_000))
        else {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        };
        seconds
    } else {
        ticks
    };
    let picture = read_picture(context.memory, picture, false)?;
    let text = match format::duration_text(locale, ticks, picture.as_deref()) {
        Ok(text) => text,
        Err(error) => return context.state.fail(context.teb, error, 0),
    };
    let count = write_units(
        context.state,
        context.teb,
        context.memory,
        buffer,
        capacity as u32,
        &text,
        true,
    )?;
    Ok(count as i32)
}

// ---- numbers and currency ----------------------------------------------

fn read_number_format(
    memory: &GuestMemory,
    address: u64,
    narrow: bool,
) -> Result<Option<NumberFormat>, ExitReason> {
    if address == 0 {
        return Ok(None);
    }
    let num_digits = memory.read_u32(address).map_err(ExitReason::MemoryFault)?;
    let leading_zero = memory
        .read_u32(address + 4)
        .map_err(ExitReason::MemoryFault)?;
    let grouping = memory
        .read_u32(address + 8)
        .map_err(ExitReason::MemoryFault)?;
    let decimal = memory
        .read_u64(address + 16)
        .map_err(ExitReason::MemoryFault)?;
    let thousand = memory
        .read_u64(address + 24)
        .map_err(ExitReason::MemoryFault)?;
    let negative_order = memory
        .read_u32(address + 32)
        .map_err(ExitReason::MemoryFault)?;
    if decimal == 0 || thousand == 0 {
        return Ok(None);
    }
    let decimal = if narrow {
        read_narrow_text(memory, decimal)?
    } else {
        read_wide_text(memory, decimal)?
    };
    let thousand = if narrow {
        read_narrow_text(memory, thousand)?
    } else {
        read_wide_text(memory, thousand)?
    };
    Ok(Some(NumberFormat {
        num_digits,
        leading_zero,
        grouping,
        decimal_sep: decimal,
        thousand_sep: thousand,
        negative_order,
    }))
}

fn read_currency_format(
    memory: &GuestMemory,
    address: u64,
    narrow: bool,
) -> Result<Option<CurrencyFormat>, ExitReason> {
    if address == 0 {
        return Ok(None);
    }
    let num_digits = memory.read_u32(address).map_err(ExitReason::MemoryFault)?;
    let leading_zero = memory
        .read_u32(address + 4)
        .map_err(ExitReason::MemoryFault)?;
    let grouping = memory
        .read_u32(address + 8)
        .map_err(ExitReason::MemoryFault)?;
    let decimal = memory
        .read_u64(address + 16)
        .map_err(ExitReason::MemoryFault)?;
    let thousand = memory
        .read_u64(address + 24)
        .map_err(ExitReason::MemoryFault)?;
    let negative_order = memory
        .read_u32(address + 32)
        .map_err(ExitReason::MemoryFault)?;
    let positive_order = memory
        .read_u32(address + 36)
        .map_err(ExitReason::MemoryFault)?;
    let symbol = memory
        .read_u64(address + 40)
        .map_err(ExitReason::MemoryFault)?;
    if decimal == 0 || thousand == 0 || symbol == 0 {
        return Ok(None);
    }
    let read = |address| {
        if narrow {
            read_narrow_text(memory, address)
        } else {
            read_wide_text(memory, address)
        }
    };
    Ok(Some(CurrencyFormat {
        num_digits,
        leading_zero,
        grouping,
        decimal_sep: read(decimal)?,
        thousand_sep: read(thousand)?,
        negative_order,
        positive_order,
        currency_symbol: read(symbol)?,
    }))
}

#[allow(clippy::too_many_arguments)]
fn custom_format_flags_valid(flags: u32, format: u64) -> bool {
    let allowed = if format == 0 {
        LOCALE_NOUSEROVERRIDE
    } else {
        0
    };
    flags & !allowed == 0
}

#[allow(clippy::too_many_arguments)]
fn number_common(
    context: &mut ServiceContext<'_>,
    locale: Option<&'static LocaleData>,
    value: u64,
    format: u64,
    buffer: u64,
    capacity: i32,
    narrow: bool,
    currency: bool,
) -> Outcome<i32> {
    let Some(locale) = locale else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    if capacity < 0 || value == 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let text_value = if narrow {
        read_narrow_text(context.memory, value)?
    } else {
        read_wide_text(context.memory, value)?
    };
    let text = if currency {
        let parsed = read_currency_format(context.memory, format, narrow)?;
        if format != 0 && parsed.is_none() {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        let fmt = parsed.unwrap_or_else(|| CurrencyFormat::from_locale(locale));
        match format::currency_text(&text_value, &fmt) {
            Ok(text) => text,
            Err(error) => return context.state.fail(context.teb, error, 0),
        }
    } else {
        let parsed = read_number_format(context.memory, format, narrow)?;
        if format != 0 && parsed.is_none() {
            return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
        }
        let fmt = parsed.unwrap_or_else(|| NumberFormat::from_locale(locale));
        match format::number_text(&text_value, &fmt) {
            Ok(text) => text,
            Err(error) => return context.state.fail(context.teb, error, 0),
        }
    };
    let count = if narrow {
        let bytes: Vec<u8> = String::from_utf16_lossy(&text).into_bytes();
        write_bytes(
            context.state,
            context.teb,
            context.memory,
            buffer,
            capacity as u32,
            &bytes,
            true,
        )?
    } else {
        write_units(
            context.state,
            context.teb,
            context.memory,
            buffer,
            capacity as u32,
            &text,
            true,
        )?
    };
    Ok(count as i32)
}

pub(crate) fn get_number_format_a(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    value: u64,
    format: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    if !custom_format_flags_valid(flags, format) {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, 0);
    }
    number_common(
        context,
        locale_from_lcid(lcid),
        value,
        format,
        buffer,
        capacity,
        true,
        false,
    )
}

pub(crate) fn get_number_format_w(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    value: u64,
    format: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    if !custom_format_flags_valid(flags, format) {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, 0);
    }
    number_common(
        context,
        locale_from_lcid(lcid),
        value,
        format,
        buffer,
        capacity,
        false,
        false,
    )
}

pub(crate) fn get_number_format_ex(
    context: &mut ServiceContext<'_>,
    locale: u64,
    flags: u32,
    value: u64,
    format: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    if !custom_format_flags_valid(flags, format) {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, 0);
    }
    let locale = date_locale(context.memory, locale)?;
    number_common(
        context, locale, value, format, buffer, capacity, false, false,
    )
}

pub(crate) fn get_currency_format_a(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    value: u64,
    format: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    if !custom_format_flags_valid(flags, format) {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, 0);
    }
    number_common(
        context,
        locale_from_lcid(lcid),
        value,
        format,
        buffer,
        capacity,
        true,
        true,
    )
}

pub(crate) fn get_currency_format_w(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    value: u64,
    format: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    if !custom_format_flags_valid(flags, format) {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, 0);
    }
    number_common(
        context,
        locale_from_lcid(lcid),
        value,
        format,
        buffer,
        capacity,
        false,
        true,
    )
}

pub(crate) fn get_currency_format_ex(
    context: &mut ServiceContext<'_>,
    locale: u64,
    flags: u32,
    value: u64,
    format: u64,
    buffer: u64,
    capacity: i32,
) -> Outcome<i32> {
    if !custom_format_flags_valid(flags, format) {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, 0);
    }
    let locale = date_locale(context.memory, locale)?;
    number_common(
        context, locale, value, format, buffer, capacity, false, true,
    )
}

// ---- calendar info -----------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn calendar_common(
    context: &mut ServiceContext<'_>,
    locale: Option<&'static LocaleData>,
    calendar: u32,
    kind: u32,
    data: u64,
    capacity: i32,
    value_out: u64,
    narrow: bool,
) -> Outcome<i32> {
    let Some(locale) = locale else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    if capacity < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(value) = format::calendar_info(locale, calendar, kind) else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    match value {
        format::CalendarValue::Number(number) => {
            if kind & LOCALE_RETURN_NUMBER != 0 {
                let required = if narrow { 4u32 } else { 2u32 };
                if capacity == 0 {
                    return Ok(required as i32);
                }
                if data == 0 || capacity < required as i32 {
                    return context
                        .state
                        .fail(context.teb, ERROR_INSUFFICIENT_BUFFER, 0);
                }
                context
                    .memory
                    .write_u32(data, number)
                    .map_err(ExitReason::MemoryFault)?;
                if value_out != 0 {
                    context
                        .memory
                        .write_u32(value_out, number)
                        .map_err(ExitReason::MemoryFault)?;
                }
                Ok(required as i32)
            } else {
                let text = number.to_string();
                if value_out != 0 {
                    context
                        .memory
                        .write_u32(value_out, number)
                        .map_err(ExitReason::MemoryFault)?;
                }
                let count = if narrow {
                    write_text_narrow(
                        context.state,
                        context.teb,
                        context.memory,
                        data,
                        capacity as u32,
                        &text,
                    )?
                } else {
                    write_text_wide(
                        context.state,
                        context.teb,
                        context.memory,
                        data,
                        capacity as u32,
                        &text,
                    )?
                };
                Ok(count as i32)
            }
        }
        format::CalendarValue::Text(text) => {
            if kind & LOCALE_RETURN_NUMBER != 0 {
                return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
            }
            let count = if narrow {
                write_text_narrow(
                    context.state,
                    context.teb,
                    context.memory,
                    data,
                    capacity as u32,
                    &text,
                )?
            } else {
                write_text_wide(
                    context.state,
                    context.teb,
                    context.memory,
                    data,
                    capacity as u32,
                    &text,
                )?
            };
            Ok(count as i32)
        }
    }
}

pub(crate) fn get_calendar_info_w(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    calendar: u32,
    kind: u32,
    data: u64,
    capacity: i32,
    value_out: u64,
) -> Outcome<i32> {
    calendar_common(
        context,
        locale_from_lcid(lcid),
        calendar,
        kind,
        data,
        capacity,
        value_out,
        false,
    )
}

pub(crate) fn get_calendar_info_a(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    calendar: u32,
    kind: u32,
    data: u64,
    capacity: i32,
    value_out: u64,
) -> Outcome<i32> {
    calendar_common(
        context,
        locale_from_lcid(lcid),
        calendar,
        kind,
        data,
        capacity,
        value_out,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn get_calendar_info_ex(
    context: &mut ServiceContext<'_>,
    locale: u64,
    calendar: u32,
    reserved: u64,
    kind: u32,
    data: u64,
    capacity: i32,
    value_out: u64,
) -> Outcome<i32> {
    if reserved != 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let locale = date_locale(context.memory, locale)?;
    calendar_common(
        context, locale, calendar, kind, data, capacity, value_out, false,
    )
}

// ---- locale identity ---------------------------------------------------

fn locale_info_common(
    context: &mut ServiceContext<'_>,
    locale: Option<&'static LocaleData>,
    kind: u32,
    output: u64,
    count: i32,
    wide: bool,
) -> Outcome<i32> {
    let Some(locale) = locale else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    if count < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    if kind & !(LOCALE_RETURN_NUMBER | LOCALE_NOUSEROVERRIDE | LOCALE_USE_CP_ACP) > 0x1FFF {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let base = kind & !(LOCALE_RETURN_NUMBER | LOCALE_NOUSEROVERRIDE | LOCALE_USE_CP_ACP);
    let Some(value) = locale::info(locale, base) else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    match value {
        InfoValue::Number(number) if kind & LOCALE_RETURN_NUMBER != 0 => {
            let required = if wide { 2u32 } else { 4u32 };
            if count == 0 {
                return Ok(required as i32);
            }
            if output == 0 || count < required as i32 {
                return context
                    .state
                    .fail(context.teb, ERROR_INSUFFICIENT_BUFFER, 0);
            }
            context
                .memory
                .write_u32(output, number)
                .map_err(ExitReason::MemoryFault)?;
            Ok(required as i32)
        }
        InfoValue::Number(number) => {
            let text = number.to_string();
            let count = if wide {
                write_text_wide(
                    context.state,
                    context.teb,
                    context.memory,
                    output,
                    count as u32,
                    &text,
                )?
            } else {
                write_text_narrow(
                    context.state,
                    context.teb,
                    context.memory,
                    output,
                    count as u32,
                    &text,
                )?
            };
            Ok(count as i32)
        }
        InfoValue::Text(_) if kind & LOCALE_RETURN_NUMBER != 0 => {
            context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0)
        }
        InfoValue::Text(text) => {
            let count = if wide {
                write_text_wide(
                    context.state,
                    context.teb,
                    context.memory,
                    output,
                    count as u32,
                    &text,
                )?
            } else {
                write_text_narrow(
                    context.state,
                    context.teb,
                    context.memory,
                    output,
                    count as u32,
                    &text,
                )?
            };
            Ok(count as i32)
        }
    }
}

pub(crate) fn nls_locale_info_w(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    kind: u32,
    output: u64,
    count: i32,
) -> Outcome<i32> {
    locale_info_common(context, locale_from_lcid(lcid), kind, output, count, true)
}

pub(crate) fn nls_locale_info_a(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    kind: u32,
    output: u64,
    count: i32,
) -> Outcome<i32> {
    locale_info_common(context, locale_from_lcid(lcid), kind, output, count, false)
}

pub(crate) fn nls_locale_info_ex(
    context: &mut ServiceContext<'_>,
    name: u64,
    kind: u32,
    output: u64,
    count: i32,
) -> Outcome<i32> {
    let locale = date_locale(context.memory, name)?;
    locale_info_common(context, locale, kind, output, count, true)
}

pub(crate) fn get_system_default_locale_name(
    context: &mut ServiceContext<'_>,
    output: u64,
    count: i32,
) -> Outcome<i32> {
    if count < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let text = locale::default_locale().name;
    write_text_wide(
        context.state,
        context.teb,
        context.memory,
        output,
        count as u32,
        text,
    )
    .map(|count| count as i32)
}

pub(crate) fn get_system_default_langid(_context: &mut ServiceContext<'_>) -> Outcome<u32> {
    Ok(locale::default_locale().langid)
}

pub(crate) fn get_user_default_ui_language(_context: &mut ServiceContext<'_>) -> Outcome<u32> {
    Ok(locale::default_locale().langid)
}

pub(crate) fn get_system_default_ui_language(_context: &mut ServiceContext<'_>) -> Outcome<u32> {
    Ok(locale::default_locale().langid)
}

pub(crate) fn is_valid_locale(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
) -> Outcome<bool> {
    if flags & !(LCID_INSTALLED | LCID_SUPPORTED) != 0 || flags == 0 {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, false);
    }
    Ok(locale_from_lcid(lcid).is_some())
}

pub(crate) fn is_valid_locale_name(context: &mut ServiceContext<'_>, name: u64) -> Outcome<bool> {
    if name == 0 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let text = read_wide_text(context.memory, name)?;
    Ok(locale::by_name(&text).is_some())
}

pub(crate) fn lcid_to_locale_name(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    output: u64,
    count: i32,
    flags: u32,
) -> Outcome<i32> {
    if flags & !0x0800_0000 != 0 || count < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(locale) = locale_from_lcid(lcid) else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    write_text_wide(
        context.state,
        context.teb,
        context.memory,
        output,
        count as u32,
        locale.name,
    )
    .map(|count| count as i32)
}

pub(crate) fn nls_locale_name_to_lcid(
    context: &mut ServiceContext<'_>,
    name: u64,
    flags: u32,
) -> Outcome<u32> {
    if flags & !0x0800_0000 != 0 {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, 0);
    }
    if name == 0 {
        return Ok(locale::default_locale().lcid);
    }
    let text = read_wide_text(context.memory, name)?;
    Ok(locale::by_name(&text).map_or(0, |locale| locale.lcid))
}

pub(crate) fn resolve_locale_name(
    context: &mut ServiceContext<'_>,
    name: u64,
    output: u64,
    count: i32,
) -> Outcome<i32> {
    if name == 0 || count < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let text = read_wide_text(context.memory, name)?;
    let Some(locale) = locale::resolve_alias(&text) else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    write_text_wide(
        context.state,
        context.teb,
        context.memory,
        output,
        count as u32,
        locale.name,
    )
    .map(|count| count as i32)
}

// ---- comparison, search, case mapping ----------------------------------

#[allow(clippy::too_many_arguments)]
fn compare_string_common(
    context: &mut ServiceContext<'_>,
    locale: &'static LocaleData,
    flags: u32,
    left: u64,
    left_count: i32,
    right: u64,
    right_count: i32,
    narrow: bool,
) -> Outcome<i32> {
    let _ = locale;
    if !collate::compare_flags_valid(flags) || left_count < -1 || right_count < -1 {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, 0);
    }
    let (left, right) = if narrow {
        (
            read_narrow_units(context.memory, left, left_count)?,
            read_narrow_units(context.memory, right, right_count)?,
        )
    } else {
        (
            read_units(context.memory, left, left_count)?,
            read_units(context.memory, right, right_count)?,
        )
    };
    Ok(collate::compare(&left, &right, flags))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compare_string_ex(
    context: &mut ServiceContext<'_>,
    locale_name: u64,
    flags: u32,
    left: u64,
    left_count: i32,
    right: u64,
    right_count: i32,
    reserved1: u64,
    reserved2: u64,
    _lparam: u64,
) -> Outcome<i32> {
    if reserved1 != 0 || reserved2 != 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(locale) = date_locale(context.memory, locale_name)? else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    compare_string_common(
        context,
        locale,
        flags,
        left,
        left_count,
        right,
        right_count,
        false,
    )
}

/// The legacy `CompareStringA`: the same engine as `CompareStringEx`, over a
/// narrow source and an LCID.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compare_string_a(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    left: u64,
    left_count: i32,
    right: u64,
    right_count: i32,
) -> Outcome<i32> {
    let Some(locale) = locale_from_lcid(lcid) else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    compare_string_common(
        context,
        locale,
        flags,
        left,
        left_count,
        right,
        right_count,
        true,
    )
}

/// The legacy `CompareStringW`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compare_string_w(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    left: u64,
    left_count: i32,
    right: u64,
    right_count: i32,
) -> Outcome<i32> {
    let Some(locale) = locale_from_lcid(lcid) else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    compare_string_common(
        context,
        locale,
        flags,
        left,
        left_count,
        right,
        right_count,
        false,
    )
}

pub(crate) fn compare_string_ordinal(
    context: &mut ServiceContext<'_>,
    left: u64,
    left_count: i32,
    right: u64,
    right_count: i32,
    ignore_case: bool,
) -> Outcome<i32> {
    if left_count < -1 || right_count < -1 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let left = read_units(context.memory, left, left_count)?;
    let right = read_units(context.memory, right, right_count)?;
    Ok(collate::compare_ordinal(&left, &right, ignore_case))
}

fn find_common(
    context: &mut ServiceContext<'_>,
    flags: u32,
    source: u64,
    source_count: i32,
    value: u64,
    value_count: i32,
    found: u64,
) -> Outcome<i32> {
    if !collate::compare_flags_valid(flags & !0x00F0_0000) || source_count < -1 || value_count < -1
    {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, -1);
    }
    let find_mode = flags & 0x00F0_0000;
    if find_mode & 0x0010_0000 != 0 && find_mode & 0x0020_0000 != 0 {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, -1);
    }
    if find_mode & 0x0040_0000 != 0 && find_mode & 0x0080_0000 != 0 {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, -1);
    }
    let source = read_units(context.memory, source, source_count)?;
    let value = read_units(context.memory, value, value_count)?;
    let result = collate::find(&source, &value, flags);
    let (index, length) = match result {
        Some((index, length)) => (index as i32, length as u32),
        None => (-1, 0),
    };
    if result.is_some() && found != 0 {
        context
            .memory
            .write_u32(found, length)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(index)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn find_nls_string(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    source: u64,
    source_count: i32,
    value: u64,
    value_count: i32,
    found: u64,
) -> Outcome<i32> {
    if locale_from_lcid(lcid).is_none() {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, -1);
    }
    find_common(
        context,
        flags,
        source,
        source_count,
        value,
        value_count,
        found,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn find_nls_string_ex(
    context: &mut ServiceContext<'_>,
    locale_name: u64,
    flags: u32,
    source: u64,
    source_count: i32,
    value: u64,
    value_count: i32,
    found: u64,
    sort_handle: u64,
    _lparam: u64,
) -> Outcome<i32> {
    if sort_handle != 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, -1);
    }
    if date_locale(context.memory, locale_name)?.is_none() {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, -1);
    }
    find_common(
        context,
        flags,
        source,
        source_count,
        value,
        value_count,
        found,
    )
}

fn map_string_common(
    context: &mut ServiceContext<'_>,
    flags: u32,
    source: u64,
    source_count: i32,
    destination: u64,
    destination_count: i32,
    narrow: bool,
) -> Outcome<i32> {
    if source_count < -1 || destination_count < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let mut units = if narrow {
        read_narrow_units(context.memory, source, source_count)?
    } else {
        read_units(context.memory, source, source_count)?
    };
    // A `-1` source count puts the terminator in the string: it is mapped,
    // written and counted, as the reference pages require.
    if source_count < 0 {
        units.push(0);
    }
    let sort_key = flags & collate::LCMAP_SORTKEY != 0;
    if sort_key {
        // The sort-key form has its own flag set, and the documented contract
        // forbids combining it with case mapping.
        if !collate::sort_key_flags_valid(flags)
            || flags & (collate::LCMAP_LOWERCASE | collate::LCMAP_UPPERCASE) != 0
        {
            return context.state.fail(context.teb, ERROR_INVALID_FLAGS, 0);
        }
        let bytes = collate::sort_key(&units, flags);
        return write_bytes(
            context.state,
            context.teb,
            context.memory,
            destination,
            destination_count as u32,
            &bytes,
            false,
        )
        .map(|count| count as i32);
    }
    let text = match collate::map_case(&units, flags) {
        Ok(text) => text,
        Err(error) => return context.state.fail(context.teb, error, 0),
    };
    let count = if narrow {
        let bytes: Vec<u8> = String::from_utf16_lossy(&text).into_bytes();
        write_bytes(
            context.state,
            context.teb,
            context.memory,
            destination,
            destination_count as u32,
            &bytes,
            false,
        )?
    } else {
        write_units(
            context.state,
            context.teb,
            context.memory,
            destination,
            destination_count as u32,
            &text,
            false,
        )?
    };
    Ok(count as i32)
}

pub(crate) fn lcmap_string_a(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    source: u64,
    source_count: i32,
    destination: u64,
    destination_count: i32,
) -> Outcome<i32> {
    if locale_from_lcid(lcid).is_none() {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    map_string_common(
        context,
        flags,
        source,
        source_count,
        destination,
        destination_count,
        true,
    )
}

pub(crate) fn lcmap_string_w(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    flags: u32,
    source: u64,
    source_count: i32,
    destination: u64,
    destination_count: i32,
) -> Outcome<i32> {
    if locale_from_lcid(lcid).is_none() {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    map_string_common(
        context,
        flags,
        source,
        source_count,
        destination,
        destination_count,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lcmap_string_ex(
    context: &mut ServiceContext<'_>,
    locale_name: u64,
    flags: u32,
    source: u64,
    source_count: i32,
    destination: u64,
    destination_count: i32,
    version: u64,
    reserved: u64,
    sort_handle: u64,
) -> Outcome<i32> {
    if version != 0 || reserved != 0 || sort_handle != 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    if date_locale(context.memory, locale_name)?.is_none() {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    map_string_common(
        context,
        flags,
        source,
        source_count,
        destination,
        destination_count,
        false,
    )
}

fn string_type_common(
    context: &mut ServiceContext<'_>,
    locale: Option<&'static LocaleData>,
    kind: u32,
    units: &[u16],
    output: u64,
) -> Outcome<bool> {
    if locale.is_none() {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    // CT_CTYPE2 is the bidirectional class table; Xenora models no
    // right-to-left layout, so it is refused rather than answered with
    // zeros. CT_CTYPE1 and CT_CTYPE3 are served.
    if kind == super::CT_CTYPE2
        || !matches!(kind, super::CT_CTYPE1 | super::CT_CTYPE3)
        || kind.count_ones() != 1
    {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, false);
    }
    if output == 0 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    for (index, unit) in units.iter().copied().enumerate() {
        let value = if kind == super::CT_CTYPE1 {
            collate::ctype1(unit)
        } else {
            collate::ctype3(unit)
        };
        context
            .memory
            .write_u16(output + index as u64 * 2, value)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(true)
}

pub(crate) fn get_string_type_a(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    kind: u32,
    source: u64,
    count: i32,
    output: u64,
) -> Outcome<bool> {
    // GetStringTypeA and GetStringTypeExA differ only in the reference page.
    get_string_type_ex_a(context, lcid, kind, source, count, output)
}

pub(crate) fn get_string_type_ex_a(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    kind: u32,
    source: u64,
    count: i32,
    output: u64,
) -> Outcome<bool> {
    if count < -1 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let mut units = read_narrow_units(context.memory, source, count)?;
    if count < 0 {
        units.push(0);
    }
    string_type_common(context, locale_from_lcid(lcid), kind, &units, output)
}

pub(crate) fn get_string_type_ex_w(
    context: &mut ServiceContext<'_>,
    lcid: u32,
    kind: u32,
    source: u64,
    count: i32,
    output: u64,
) -> Outcome<bool> {
    if count < -1 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let mut units = read_units(context.memory, source, count)?;
    if count < 0 {
        units.push(0);
    }
    string_type_common(context, locale_from_lcid(lcid), kind, &units, output)
}

/// The legacy `GetStringTypeW` carries no locale; the reference pages use the
/// system default, which is this runtime's default `en-US`.
pub(crate) fn get_string_type_w(
    context: &mut ServiceContext<'_>,
    kind: u32,
    source: u64,
    count: i32,
    output: u64,
) -> Outcome<bool> {
    if count < -1 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let mut units = read_units(context.memory, source, count)?;
    if count < 0 {
        units.push(0);
    }
    string_type_common(
        context,
        Some(locale::default_locale()),
        kind,
        &units,
        output,
    )
}

fn fold_common(
    context: &mut ServiceContext<'_>,
    flags: u32,
    source: u64,
    count: i32,
    destination: u64,
    destination_count: i32,
    narrow: bool,
) -> Outcome<i32> {
    if count < -1 || destination_count < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let units = if narrow {
        read_narrow_units(context.memory, source, count)?
    } else {
        read_units(context.memory, source, count)?
    };
    let mut text = match collate::fold(&units, flags) {
        Ok(text) => text,
        Err(error) => return context.state.fail(context.teb, error, 0),
    };
    if count < 0 {
        text.push(0);
    }
    let written = if narrow {
        // The lossy UTF-8 encoding already carries the NUL unit as a zero
        // byte, so the explicit terminator flag stays false and the count
        // still includes it.
        let bytes: Vec<u8> = String::from_utf16_lossy(&text).into_bytes();
        write_bytes(
            context.state,
            context.teb,
            context.memory,
            destination,
            destination_count as u32,
            &bytes,
            false,
        )?
    } else {
        write_units(
            context.state,
            context.teb,
            context.memory,
            destination,
            destination_count as u32,
            &text,
            false,
        )?
    };
    Ok(written as i32)
}

pub(crate) fn fold_string_a(
    context: &mut ServiceContext<'_>,
    flags: u32,
    source: u64,
    count: i32,
    destination: u64,
    destination_count: i32,
) -> Outcome<i32> {
    fold_common(
        context,
        flags,
        source,
        count,
        destination,
        destination_count,
        true,
    )
}

pub(crate) fn fold_string_w(
    context: &mut ServiceContext<'_>,
    flags: u32,
    source: u64,
    count: i32,
    destination: u64,
    destination_count: i32,
) -> Outcome<i32> {
    fold_common(
        context,
        flags,
        source,
        count,
        destination,
        destination_count,
        false,
    )
}

// ---- geolocation and code pages ----------------------------------------

fn geo_info_common(
    context: &mut ServiceContext<'_>,
    entry: Option<&'static geo::GeoEntry>,
    kind: u32,
    data: u64,
    count: i32,
    narrow: bool,
) -> Outcome<i32> {
    let Some(entry) = entry else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    if count < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let Some(value) = entry.info(kind) else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    let text = match value {
        geo::GeoValue::Text(text) => text,
        geo::GeoValue::Number(number) => number.to_string(),
    };
    let count = if narrow {
        write_text_narrow(
            context.state,
            context.teb,
            context.memory,
            data,
            count as u32,
            &text,
        )?
    } else {
        write_text_wide(
            context.state,
            context.teb,
            context.memory,
            data,
            count as u32,
            &text,
        )?
    };
    Ok(count as i32)
}

pub(crate) fn get_geo_info_w(
    context: &mut ServiceContext<'_>,
    geoid: u32,
    kind: u32,
    data: u64,
    count: i32,
    _language: u32,
) -> Outcome<i32> {
    geo_info_common(context, geo::geo_by_id(geoid), kind, data, count, false)
}

pub(crate) fn get_geo_info_a(
    context: &mut ServiceContext<'_>,
    geoid: u32,
    kind: u32,
    data: u64,
    count: i32,
    _language: u32,
) -> Outcome<i32> {
    geo_info_common(context, geo::geo_by_id(geoid), kind, data, count, true)
}

pub(crate) fn get_geo_info_ex(
    context: &mut ServiceContext<'_>,
    location: u64,
    kind: u32,
    data: u64,
    count: i32,
) -> Outcome<i32> {
    if location == 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let text = read_wide_text(context.memory, location)?;
    let entry = geo::geo_by_iso2(&text);
    geo_info_common(context, entry, kind, data, count, false)
}

pub(crate) fn get_user_geo_id(context: &mut ServiceContext<'_>, geo_class: u32) -> Outcome<u32> {
    if geo_class != 16 {
        return Ok(0);
    }
    Ok(context.state.nls.lock().expect("NLS state").geo_id)
}

pub(crate) fn set_user_geo_id(context: &mut ServiceContext<'_>, geoid: u32) -> Outcome<bool> {
    if geo::geo_by_id(geoid).is_none() {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    context.state.nls.lock().expect("NLS state").geo_id = geoid;
    Ok(true)
}

fn cp_info_ex_common(
    context: &mut ServiceContext<'_>,
    codepage: u32,
    flags: u32,
    output: u64,
    narrow: bool,
) -> Outcome<bool> {
    if output == 0 || flags != 0 || !super::codepage_serves(codepage) {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let name = geo::codepage_name(codepage).unwrap_or("UTF-8");
    if narrow {
        let mut bytes = [0u8; 284];
        bytes[..4].copy_from_slice(&geo::codepage_widest(codepage).to_le_bytes());
        bytes[4] = b'?';
        bytes[18..20].copy_from_slice(&(b'?' as u16).to_le_bytes());
        bytes[20..24].copy_from_slice(&codepage.to_le_bytes());
        for (index, byte) in name.bytes().take(259).enumerate() {
            bytes[24 + index] = byte;
        }
        context
            .memory
            .write_bytes(output, &bytes)
            .map_err(ExitReason::MemoryFault)?;
    } else {
        // CPINFOEXW: five leading fields, then `WCHAR CodePageName[MAX_PATH]`,
        // 544 bytes in total on x64. The name field holds up to 259 units and
        // its terminator; the rest of the fixed array stays zero.
        let mut bytes = [0u8; 544];
        bytes[..4].copy_from_slice(&geo::codepage_widest(codepage).to_le_bytes());
        bytes[4] = b'?';
        bytes[18..20].copy_from_slice(&(b'?' as u16).to_le_bytes());
        bytes[20..24].copy_from_slice(&codepage.to_le_bytes());
        for (index, unit) in name.encode_utf16().take(259).enumerate() {
            bytes[24 + index * 2..26 + index * 2].copy_from_slice(&unit.to_le_bytes());
        }
        context
            .memory
            .write_bytes(output, &bytes)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(true)
}

pub(crate) fn get_cp_info_ex_w(
    context: &mut ServiceContext<'_>,
    codepage: u32,
    flags: u32,
    output: u64,
) -> Outcome<bool> {
    cp_info_ex_common(context, codepage, flags, output, false)
}

pub(crate) fn get_cp_info_ex_a(
    context: &mut ServiceContext<'_>,
    codepage: u32,
    flags: u32,
    output: u64,
) -> Outcome<bool> {
    cp_info_ex_common(context, codepage, flags, output, true)
}

// ---- normalization and IDN ---------------------------------------------

pub(crate) fn normalize_string(
    context: &mut ServiceContext<'_>,
    form: i32,
    source: u64,
    source_length: i32,
    destination: u64,
    destination_length: i32,
) -> Outcome<i32> {
    if !normaliz::form_valid(form) {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    if source == 0 || source_length < -1 || destination_length < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let units = read_units(context.memory, source, source_length)?;
    if let Some(index) = normaliz::first_invalid_unit(&units) {
        return context
            .state
            .fail(context.teb, ERROR_NO_UNICODE_TRANSLATION, -(index as i32));
    }
    let terminated = source_length < 0;
    let Some(mut text) = normaliz::normalize(&units, form) else {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    };
    if terminated {
        text.push(0);
    }
    let required = text.len() as i32;
    if destination_length == 0 {
        return Ok(required);
    }
    if destination == 0 || destination_length < required {
        return context
            .state
            .fail(context.teb, ERROR_INSUFFICIENT_BUFFER, -required);
    }
    for (index, unit) in text.iter().copied().enumerate() {
        context
            .memory
            .write_u16(destination + index as u64 * 2, unit)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(required)
}

pub(crate) fn is_normalized_string(
    context: &mut ServiceContext<'_>,
    form: i32,
    source: u64,
    length: i32,
) -> Outcome<bool> {
    if !normaliz::form_valid(form) {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    if source == 0 || length < -1 {
        return context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false);
    }
    let units = read_units(context.memory, source, length)?;
    if normaliz::first_invalid_unit(&units).is_some() {
        return context
            .state
            .fail(context.teb, ERROR_NO_UNICODE_TRANSLATION, false);
    }
    match normaliz::is_normalized(&units, form) {
        Some(value) => Ok(value),
        None => context
            .state
            .fail(context.teb, ERROR_INVALID_PARAMETER, false),
    }
}

#[derive(Clone, Copy)]
enum IdnMode {
    Ascii,
    Unicode,
    Nameprep,
}

fn idn_common(
    context: &mut ServiceContext<'_>,
    flags: u32,
    source: u64,
    length: i32,
    destination: u64,
    destination_length: i32,
    mode: IdnMode,
) -> Outcome<i32> {
    // IDN_ALLOW_UNASSIGNED is accepted for callers that set it, but the bounded
    // Ascii/Unicode converter has no assignment table. IDN_USE_STD3_ASCII_RULES
    // is applied. The other two documented modes change parsing in ways this
    // implementation does not provide, so refusing them is better than ignoring them.
    const SUPPORTED_IDN_FLAGS: u32 = 0x0000_0001 | 0x0000_0002;
    if flags & !SUPPORTED_IDN_FLAGS != 0 {
        return context.state.fail(context.teb, ERROR_INVALID_FLAGS, 0);
    }
    if source == 0 || length < -1 || destination_length < 0 {
        return context.state.fail(context.teb, ERROR_INVALID_PARAMETER, 0);
    }
    let units = read_units(context.memory, source, length)?;
    if normaliz::first_invalid_unit(&units).is_some() {
        return context
            .state
            .fail(context.teb, ERROR_NO_UNICODE_TRANSLATION, 0);
    }
    // The documented IdnToAscii contract rejects U+0001 through U+0020 and
    // U+007F in every mode. A single trailing NUL is the counted terminator
    // and is allowed; any other NUL is a control character.
    let body = units.strip_suffix(&[0]).unwrap_or(&units);
    if body
        .iter()
        .any(|unit| (1..=0x20).contains(unit) || *unit == 0x007F)
    {
        return context.state.fail(context.teb, ERROR_INVALID_NAME, 0);
    }
    let (text, narrow) = match mode {
        IdnMode::Ascii => match normaliz::idn_to_ascii(body, flags) {
            Ok(text) => (text.encode_utf16().collect::<Vec<_>>(), true),
            Err(error) => return context.state.fail(context.teb, error, 0),
        },
        IdnMode::Unicode => match normaliz::idn_to_unicode(body, flags) {
            Ok(text) => (text, false),
            Err(error) => return context.state.fail(context.teb, error, 0),
        },
        IdnMode::Nameprep => match String::from_utf16(body) {
            Ok(text) => match xenora_nls::idna::to_nameprep_unicode(&text, flags) {
                Ok(out) => (out.encode_utf16().collect::<Vec<_>>(), false),
                Err(err) => {
                    let code = match err {
                        xenora_nls::NlsError::InvalidName => ERROR_INVALID_NAME,
                        xenora_nls::NlsError::InvalidFlags => ERROR_INVALID_FLAGS,
                        xenora_nls::NlsError::InvalidUnicode => ERROR_NO_UNICODE_TRANSLATION,
                        _ => ERROR_INVALID_PARAMETER,
                    };
                    return context.state.fail(context.teb, code, 0);
                }
            },
            Err(_) => {
                return context
                    .state
                    .fail(context.teb, ERROR_NO_UNICODE_TRANSLATION, 0);
            }
        },
    };
    let count = if narrow {
        let bytes: Vec<u8> = String::from_utf16_lossy(&text).into_bytes();
        write_bytes(
            context.state,
            context.teb,
            context.memory,
            destination,
            destination_length as u32,
            &bytes,
            true,
        )?
    } else {
        write_units(
            context.state,
            context.teb,
            context.memory,
            destination,
            destination_length as u32,
            &text,
            true,
        )?
    };
    Ok(count as i32)
}

pub(crate) fn idn_to_ascii(
    context: &mut ServiceContext<'_>,
    flags: u32,
    source: u64,
    length: i32,
    destination: u64,
    destination_length: i32,
) -> Outcome<i32> {
    idn_common(
        context,
        flags,
        source,
        length,
        destination,
        destination_length,
        IdnMode::Ascii,
    )
}

pub(crate) fn idn_to_unicode(
    context: &mut ServiceContext<'_>,
    flags: u32,
    source: u64,
    length: i32,
    destination: u64,
    destination_length: i32,
) -> Outcome<i32> {
    idn_common(
        context,
        flags,
        source,
        length,
        destination,
        destination_length,
        IdnMode::Unicode,
    )
}

pub(crate) fn idn_to_nameprep_unicode(
    context: &mut ServiceContext<'_>,
    flags: u32,
    source: u64,
    length: i32,
    destination: u64,
    destination_length: i32,
) -> Outcome<i32> {
    idn_common(
        context,
        flags,
        source,
        length,
        destination,
        destination_length,
        IdnMode::Nameprep,
    )
}

// ---- callback enumerations ---------------------------------------------

/// The documented callback shape of each `Enum*` family. Windows passes the
/// enumerated string first; the trailing arguments differ by family.
#[derive(Clone, Copy)]
enum EnumShape {
    Value,
    LocaleEx,
    DateEx,
    TimeEx,
    CalendarEx,
}

struct EnumTask {
    entries: Vec<(Option<String>, String)>,
    next: usize,
    callback: u64,
    lparam: u64,
    wide: bool,
    ex: bool,
    shape: EnumShape,
    allocated: u64,
}

impl EnumTask {
    fn step(
        &mut self,
        memory: &mut GuestMemory,
        proceed: bool,
    ) -> Result<CallbackStep, ExitReason> {
        if self.allocated != 0 {
            memory.release_module_data(self.allocated);
            self.allocated = 0;
        }
        if !proceed {
            return Ok(CallbackStep::Return(0));
        }
        let (locale, value) = match self.entries.get(self.next) {
            Some((locale, value)) => (locale.clone(), value.clone()),
            None => return Ok(CallbackStep::Return(1)),
        };
        self.next += 1;
        let mut block = Vec::new();
        let locale_offset = if self.ex {
            let offset = block.len() as u64;
            if self.wide {
                for unit in locale.as_deref().unwrap_or_default().encode_utf16() {
                    block.extend(unit.to_le_bytes());
                }
                block.extend(0u16.to_le_bytes());
            } else {
                block.extend(locale.as_deref().unwrap_or_default().as_bytes());
                block.push(0);
            }
            Some(offset)
        } else {
            None
        };
        let value_offset = block.len() as u64;
        if self.wide {
            for unit in value.encode_utf16() {
                block.extend(unit.to_le_bytes());
            }
            block.extend(0u16.to_le_bytes());
        } else {
            block.extend(value.as_bytes());
            block.push(0);
        }
        let Ok(base) = memory.map_module_data(&block) else {
            return Ok(CallbackStep::Return(0));
        };
        self.allocated = base;
        let value = base + value_offset;
        let locale = base + locale_offset.unwrap_or(0);
        let args = match (self.ex, self.shape) {
            (true, EnumShape::LocaleEx) => [locale, 0, self.lparam, 0],
            (true, EnumShape::DateEx) => [value, 1, self.lparam, 0],
            (true, EnumShape::TimeEx) => [value, self.lparam, 0, 0],
            (true, EnumShape::CalendarEx) => [value, 1, 0, self.lparam],
            _ => [value, 0, 0, 0],
        };
        Ok(CallbackStep::Call {
            entry: self.callback,
            args,
        })
    }
}

impl CallbackTask for EnumTask {
    fn resume(
        &mut self,
        result: u64,
        _teb: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        self.step(memory, result as u32 != 0)
    }
}

fn callback_valid(memory: &GuestMemory, callback: u64) -> bool {
    callback != 0 && memory.fetch_instruction_byte(callback).is_ok()
}

fn start_enum(
    memory: &mut GuestMemory,
    entries: Vec<(Option<String>, String)>,
    callback: u64,
    lparam: u64,
    wide: bool,
    ex: bool,
    shape: EnumShape,
) -> Outcome<CallbackStart> {
    if entries.is_empty() {
        return Ok(CallbackStart::Return(1));
    }
    let mut task = EnumTask {
        entries,
        next: 0,
        callback,
        lparam,
        wide,
        ex,
        shape,
        allocated: 0,
    };
    match task.step(memory, true)? {
        CallbackStep::Call { entry, args } => Ok(CallbackStart::Call {
            task: Box::new(task),
            entry,
            args,
        }),
        CallbackStep::Return(value) => Ok(CallbackStart::Return(value)),
    }
}

fn locale_entries(ex: bool) -> Vec<(Option<String>, String)> {
    locale::CATALOGUE
        .iter()
        .filter(|locale| !locale.name.is_empty())
        .map(|locale| {
            if ex {
                (Some(locale.name.to_owned()), locale.name.to_owned())
            } else {
                (None, locale.name.to_owned())
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn enum_locales(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    callback: u64,
    flags: u32,
    lparam: u64,
    wide: bool,
    ex: bool,
) -> Outcome<CallbackStart> {
    if !callback_valid(memory, callback) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    }
    if ex {
        if flags & !0x0000_0003 != 0 {
            return state.fail(teb, ERROR_INVALID_FLAGS, CallbackStart::Return(0));
        }
    } else if flags == 0 || flags & !(LCID_INSTALLED | LCID_SUPPORTED) != 0 {
        return state.fail(teb, ERROR_INVALID_FLAGS, CallbackStart::Return(0));
    }
    start_enum(
        memory,
        locale_entries(ex),
        callback,
        lparam,
        wide,
        ex,
        EnumShape::LocaleEx,
    )
}

pub(crate) fn enum_system_locales_a(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    flags: u32,
) -> Outcome<CallbackStart> {
    enum_locales(state, memory, teb, callback, flags, 0, false, false)
}

pub(crate) fn enum_system_locales_w(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    flags: u32,
) -> Outcome<CallbackStart> {
    enum_locales(state, memory, teb, callback, flags, 0, true, false)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enum_system_locales_ex(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    flags: u32,
    lparam: u64,
    reserved: u64,
) -> Outcome<CallbackStart> {
    if reserved != 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    }
    enum_locales(state, memory, teb, callback, flags, lparam, true, true)
}

fn date_format_entries(
    locale: &LocaleData,
    flags: u32,
    ex: bool,
) -> Result<Vec<(Option<String>, String)>, u32> {
    const SHORT: u32 = 0x1;
    const LONG: u32 = 0x2;
    const YEARMONTH: u32 = 0x8;
    const MONTHDAY: u32 = 0x80;
    const LTR: u32 = 0x10;
    const RTL: u32 = 0x20;
    if flags & !(SHORT | LONG | YEARMONTH | MONTHDAY | LTR | RTL) != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    if flags & RTL != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut entries = Vec::new();
    let mut push = |format: &str| {
        entries.push(if ex {
            (Some(locale.name.to_owned()), format.to_owned())
        } else {
            (None, format.to_owned())
        });
    };
    let selectors = flags & (SHORT | LONG | YEARMONTH | MONTHDAY);
    if selectors == 0 || selectors & SHORT != 0 {
        push(locale.short_date);
    }
    if selectors & LONG != 0 {
        push(locale.long_date);
    }
    if selectors & YEARMONTH != 0 {
        push(locale.year_month);
    }
    if selectors & MONTHDAY != 0 {
        push(super::format::month_day_for_enumeration(locale));
    }
    Ok(entries)
}

#[allow(clippy::too_many_arguments)]
fn enum_date(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    callback: u64,
    locale: Option<&'static LocaleData>,
    flags: u32,
    lparam: u64,
    wide: bool,
    ex: bool,
) -> Outcome<CallbackStart> {
    if !callback_valid(memory, callback) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    }
    let Some(locale) = locale else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    };
    let entries = match date_format_entries(locale, flags, ex) {
        Ok(entries) => entries,
        Err(error) => return state.fail(teb, error, CallbackStart::Return(0)),
    };
    start_enum(
        memory,
        entries,
        callback,
        lparam,
        wide,
        ex,
        EnumShape::DateEx,
    )
}

pub(crate) fn enum_date_formats_a(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    lcid: u32,
    flags: u32,
) -> Outcome<CallbackStart> {
    enum_date(
        state,
        memory,
        teb,
        callback,
        locale_from_lcid(lcid),
        flags,
        0,
        false,
        false,
    )
}

pub(crate) fn enum_date_formats_w(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    lcid: u32,
    flags: u32,
) -> Outcome<CallbackStart> {
    enum_date(
        state,
        memory,
        teb,
        callback,
        locale_from_lcid(lcid),
        flags,
        0,
        true,
        false,
    )
}

pub(crate) fn enum_date_formats_ex_a(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    lcid: u32,
    flags: u32,
) -> Outcome<CallbackStart> {
    enum_date(
        state,
        memory,
        teb,
        callback,
        locale_from_lcid(lcid),
        flags,
        0,
        false,
        false,
    )
}

pub(crate) fn enum_date_formats_ex_w(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    lcid: u32,
    flags: u32,
) -> Outcome<CallbackStart> {
    enum_date(
        state,
        memory,
        teb,
        callback,
        locale_from_lcid(lcid),
        flags,
        0,
        true,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enum_date_formats_ex_ex(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    locale_name: u64,
    flags: u32,
    lparam: u64,
) -> Outcome<CallbackStart> {
    let locale = match locale_by_name_result(memory, locale_name)? {
        Some(locale) => Some(locale),
        None => return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0)),
    };
    enum_date(
        state, memory, teb, callback, locale, flags, lparam, true, true,
    )
}

fn time_format_entries(
    locale: &LocaleData,
    flags: u32,
    ex: bool,
) -> Result<Vec<(Option<String>, String)>, u32> {
    const NOSECONDS: u32 = 0x2;
    if flags & !NOSECONDS != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    let format = if flags & NOSECONDS != 0 {
        locale.short_time
    } else {
        locale.time_format
    };
    Ok(vec![if ex {
        (Some(locale.name.to_owned()), format.to_owned())
    } else {
        (None, format.to_owned())
    }])
}

#[allow(clippy::too_many_arguments)]
fn enum_time(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    callback: u64,
    locale: Option<&'static LocaleData>,
    flags: u32,
    lparam: u64,
    wide: bool,
    ex: bool,
) -> Outcome<CallbackStart> {
    if !callback_valid(memory, callback) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    }
    let Some(locale) = locale else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    };
    let entries = match time_format_entries(locale, flags, ex) {
        Ok(entries) => entries,
        Err(error) => return state.fail(teb, error, CallbackStart::Return(0)),
    };
    start_enum(
        memory,
        entries,
        callback,
        lparam,
        wide,
        ex,
        EnumShape::TimeEx,
    )
}

pub(crate) fn enum_time_formats_a(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    lcid: u32,
    flags: u32,
) -> Outcome<CallbackStart> {
    enum_time(
        state,
        memory,
        teb,
        callback,
        locale_from_lcid(lcid),
        flags,
        0,
        false,
        false,
    )
}

pub(crate) fn enum_time_formats_w(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    lcid: u32,
    flags: u32,
) -> Outcome<CallbackStart> {
    enum_time(
        state,
        memory,
        teb,
        callback,
        locale_from_lcid(lcid),
        flags,
        0,
        true,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enum_time_formats_ex(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    locale_name: u64,
    flags: u32,
    lparam: u64,
) -> Outcome<CallbackStart> {
    let locale = match locale_by_name_result(memory, locale_name)? {
        Some(locale) => Some(locale),
        None => return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0)),
    };
    enum_time(
        state, memory, teb, callback, locale, flags, lparam, true, true,
    )
}

fn calendar_entries(
    locale: &LocaleData,
    calendar: u32,
    kind: u32,
    ex: bool,
) -> Result<Vec<(Option<String>, String)>, u32> {
    if calendar != 1 && calendar != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let base = kind & !(LOCALE_RETURN_NUMBER | LOCALE_USE_CP_ACP);
    let indices: Vec<u32> = match base {
        0x0000_0007..=0x0000_000D => (0x0000_0007..=0x0000_000D).collect(),
        0x0000_000E..=0x0000_0014 => (0x0000_000E..=0x0000_0014).collect(),
        0x0000_0015..=0x0000_0021 => (0x0000_0015..=0x0000_0021).collect(),
        0x0000_0022..=0x0000_002E => (0x0000_0022..=0x0000_002E).collect(),
        0x0000_0031..=0x0000_0037 => (0x0000_0031..=0x0000_0037).collect(),
        _ => vec![base],
    };
    let mut entries = Vec::new();
    for kind in indices {
        let Some(value) = format::calendar_info(locale, calendar, kind) else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        let text = match value {
            format::CalendarValue::Text(text) => text,
            format::CalendarValue::Number(number) => number.to_string(),
        };
        entries.push(if ex {
            (Some(locale.name.to_owned()), text)
        } else {
            (None, text)
        });
    }
    Ok(entries)
}

#[allow(clippy::too_many_arguments)]
fn enum_calendar(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    callback: u64,
    locale: Option<&'static LocaleData>,
    calendar: u32,
    kind: u32,
    lparam: u64,
    wide: bool,
    ex: bool,
) -> Outcome<CallbackStart> {
    if !callback_valid(memory, callback) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    }
    let Some(locale) = locale else {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    };
    let entries = match calendar_entries(locale, calendar, kind, ex) {
        Ok(entries) => entries,
        Err(error) => return state.fail(teb, error, CallbackStart::Return(0)),
    };
    start_enum(
        memory,
        entries,
        callback,
        lparam,
        wide,
        ex,
        EnumShape::CalendarEx,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enum_calendar_info_a(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    lcid: u32,
    calendar: u32,
    kind: u32,
) -> Outcome<CallbackStart> {
    enum_calendar(
        state,
        memory,
        teb,
        callback,
        locale_from_lcid(lcid),
        calendar,
        kind,
        0,
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enum_calendar_info_w(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    lcid: u32,
    calendar: u32,
    kind: u32,
) -> Outcome<CallbackStart> {
    enum_calendar(
        state,
        memory,
        teb,
        callback,
        locale_from_lcid(lcid),
        calendar,
        kind,
        0,
        true,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enum_calendar_info_ex_a(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    lcid: u32,
    calendar: u32,
    kind: u32,
) -> Outcome<CallbackStart> {
    enum_calendar(
        state,
        memory,
        teb,
        callback,
        locale_from_lcid(lcid),
        calendar,
        kind,
        0,
        false,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enum_calendar_info_ex_w(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    lcid: u32,
    calendar: u32,
    kind: u32,
) -> Outcome<CallbackStart> {
    enum_calendar(
        state,
        memory,
        teb,
        callback,
        locale_from_lcid(lcid),
        calendar,
        kind,
        0,
        true,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn enum_calendar_info_ex_ex(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    locale_name: u64,
    calendar: u32,
    reserved: u64,
    kind: u32,
    lparam: u64,
) -> Outcome<CallbackStart> {
    if reserved != 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    }
    let locale = match locale_by_name_result(memory, locale_name)? {
        Some(locale) => Some(locale),
        None => return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0)),
    };
    enum_calendar(
        state, memory, teb, callback, locale, calendar, kind, lparam, true, true,
    )
}

struct GeoEnumTask {
    entries: Vec<u32>,
    next: usize,
    callback: u64,
}

impl CallbackTask for GeoEnumTask {
    fn resume(
        &mut self,
        result: u64,
        _teb: u64,
        _memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        if result as u32 == 0 {
            return Ok(CallbackStep::Return(0));
        }
        match self.entries.get(self.next) {
            Some(&geoid) => {
                self.next += 1;
                Ok(CallbackStep::Call {
                    entry: self.callback,
                    args: [u64::from(geoid), 0, 0, 0],
                })
            }
            None => Ok(CallbackStep::Return(1)),
        }
    }
}

pub(crate) fn enum_system_geo_id(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    geo_class: u32,
    parent: u32,
    callback: u64,
) -> Outcome<CallbackStart> {
    if geo_class != 16 || !callback_valid(memory, callback) {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    }
    let entries: Vec<u32> = geo::GEOS
        .iter()
        .filter(|entry| parent == 0 || entry.parent == parent)
        .map(|entry| entry.id)
        .collect();
    if entries.is_empty() {
        return Ok(CallbackStart::Return(1));
    }
    let first = entries[0];
    let task = GeoEnumTask {
        entries,
        next: 1,
        callback,
    };
    Ok(CallbackStart::Call {
        task: Box::new(task),
        entry: callback,
        args: [u64::from(first), 0, 0, 0],
    })
}

pub(crate) fn enum_system_code_pages_a(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    flags: u32,
) -> Outcome<CallbackStart> {
    if !callback_valid(memory, callback) || flags & !0x3 != 0 || flags == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    }
    let entries = geo::CODE_PAGES
        .iter()
        .map(|number| (None, number.to_string()))
        .collect();
    start_enum(memory, entries, callback, 0, false, false, EnumShape::Value)
}

pub(crate) fn enum_system_code_pages_w(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    teb: u64,
    _scratch: u64,
    callback: u64,
    flags: u32,
) -> Outcome<CallbackStart> {
    if !callback_valid(memory, callback) || flags & !0x3 != 0 || flags == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, CallbackStart::Return(0));
    }
    let entries = geo::CODE_PAGES
        .iter()
        .map(|number| (None, number.to_string()))
        .collect();
    start_enum(memory, entries, callback, 0, true, false, EnumShape::Value)
}
