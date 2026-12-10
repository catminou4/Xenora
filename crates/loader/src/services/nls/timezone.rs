// SPDX-License-Identifier: GPL-3.0-or-later

//! The timezone and daylight-saving engine.
//!
//! The session starts in UTC, exactly as the runtime did before this module
//! existed, so `runtime_datetime`, `guest_locale_iso` and `runtime_sysinfo`
//! keep their answers until a guest calls `SetTimeZoneInformation` or
//! `SetDynamicTimeZoneInformation`. The catalogue of settable zones is a
//! deterministic, public subset: UTC, Pacific Standard Time, Central Europe
//! Standard Time, Romance Standard Time (Paris) and Tokyo Standard Time.
//!
//! The DST rule follows the documented `TIME_ZONE_INFORMATION` contract: a
//! zero `wMonth` disables daylight saving; a zero `wYear` in a transition
//! date makes it relative (`wDayOfWeek` plus `wDay` 1..=5, 5 meaning the last
//! occurrence); a nonzero `wYear` is an absolute date. Transition times are
//! local times expressed with the bias that is in effect before the
//! transition, which is how Microsoft defines them. The conversion is done in
//! integer seconds from the documented Gregorian calendar, never through the
//! host clock or timezone database.

use super::{
    FILETIME_UNIX_EPOCH, TIME_ZONE_ID_DAYLIGHT, TIME_ZONE_ID_STANDARD, TIME_ZONE_ID_UNKNOWN,
};
use crate::cpu::ExitReason;
use crate::memory::GuestMemory;

/// A `SYSTEMTIME` with the documented eight fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SystemTime {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub millisecond: u16,
}

impl SystemTime {
    pub(crate) const ZERO: Self = Self {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        millisecond: 0,
    };

    pub(crate) fn read(memory: &GuestMemory, address: u64) -> Result<Self, ExitReason> {
        Ok(Self {
            year: memory.read_u16(address).map_err(ExitReason::MemoryFault)?,
            month: memory
                .read_u16(address + 2)
                .map_err(ExitReason::MemoryFault)?,
            day_of_week: memory
                .read_u16(address + 4)
                .map_err(ExitReason::MemoryFault)?,
            day: memory
                .read_u16(address + 6)
                .map_err(ExitReason::MemoryFault)?,
            hour: memory
                .read_u16(address + 8)
                .map_err(ExitReason::MemoryFault)?,
            minute: memory
                .read_u16(address + 10)
                .map_err(ExitReason::MemoryFault)?,
            second: memory
                .read_u16(address + 12)
                .map_err(ExitReason::MemoryFault)?,
            millisecond: memory
                .read_u16(address + 14)
                .map_err(ExitReason::MemoryFault)?,
        })
    }

    pub(crate) fn write(&self, memory: &mut GuestMemory, address: u64) -> Result<(), ExitReason> {
        for (index, unit) in [
            self.year,
            self.month,
            self.day_of_week,
            self.day,
            self.hour,
            self.minute,
            self.second,
            self.millisecond,
        ]
        .into_iter()
        .enumerate()
        {
            memory
                .write_u16(address + index as u64 * 2, unit)
                .map_err(ExitReason::MemoryFault)?;
        }
        Ok(())
    }

    /// Whether the date and time fields are in the ranges the conversion
    /// functions accept. The weekday is ignored: it is recomputed.
    pub(crate) fn valid(&self) -> bool {
        self.valid_date() && self.valid_time()
    }

    /// The date members, ignoring the time members as the date-formatting
    /// functions require.
    pub(crate) fn valid_date(&self) -> bool {
        (1601..=30827).contains(&self.year)
            && (1..=12).contains(&self.month)
            && self.day >= 1
            && self.day <= days_in_month(self.year, self.month)
    }

    /// The time members, ignoring the date members as the time-formatting
    /// functions require.
    pub(crate) fn valid_time(&self) -> bool {
        self.hour <= 23 && self.minute <= 59 && self.second <= 59 && self.millisecond <= 999
    }
}

/// One modelled timezone, with the same fields as the documented
/// `DYNAMIC_TIME_ZONE_INFORMATION`.
#[derive(Clone, Debug)]
pub(crate) struct TimeZone {
    pub bias: i32,
    pub standard_name: String,
    pub standard_date: SystemTime,
    pub standard_bias: i32,
    pub daylight_name: String,
    pub daylight_date: SystemTime,
    pub daylight_bias: i32,
    pub key_name: String,
    pub daylight_disabled: bool,
}

impl TimeZone {
    pub(crate) fn utc() -> Self {
        Self {
            bias: 0,
            standard_name: "Coordinated Universal Time".into(),
            standard_date: SystemTime::ZERO,
            standard_bias: 0,
            daylight_name: "Coordinated Universal Time".into(),
            daylight_date: SystemTime::ZERO,
            daylight_bias: 0,
            key_name: "UTC".into(),
            daylight_disabled: false,
        }
    }

    /// Whether the zone has a usable daylight rule. Both transition dates
    /// must name a month, and the guest must not have disabled daylight time.
    pub(crate) fn has_daylight(&self) -> bool {
        !self.daylight_disabled && self.standard_date.month != 0 && self.daylight_date.month != 0
    }

    /// The bias in minutes for a UTC instant, and whether it is daylight.
    pub(crate) fn bias_at(&self, utc_seconds: i64) -> (i32, bool) {
        if !self.has_daylight() {
            return (self.bias.saturating_add(self.standard_bias), false);
        }
        let standard_local = utc_seconds
            .saturating_sub(i64::from(self.bias.saturating_add(self.standard_bias)) * 60);
        let year = civil_from_days(standard_local.div_euclid(86_400)).0;
        if self.in_daylight(utc_seconds, year) {
            return (self.bias.saturating_add(self.daylight_bias), true);
        }
        (self.bias.saturating_add(self.standard_bias), false)
    }

    fn in_daylight(&self, utc_seconds: i64, year: i32) -> bool {
        let Some(start) = transition_utc(&self.daylight_date, year, self.bias + self.standard_bias)
        else {
            return false;
        };
        let Some(end) = transition_utc(&self.standard_date, year, self.bias + self.daylight_bias)
        else {
            return false;
        };
        if start < end {
            utc_seconds >= start && utc_seconds < end
        } else {
            // A southern-hemisphere rule: daylight starts late in the year
            // and ends early in the next one.
            utc_seconds >= start || utc_seconds < end
        }
    }

    /// The `TIME_ZONE_ID_*` value for a UTC instant.
    pub(crate) fn state_at(&self, utc_seconds: i64) -> u32 {
        if !self.has_daylight() {
            return TIME_ZONE_ID_UNKNOWN;
        }
        if self.bias_at(utc_seconds).1 {
            TIME_ZONE_ID_DAYLIGHT
        } else {
            TIME_ZONE_ID_STANDARD
        }
    }

    /// UTC to local seconds. The caller has already checked validity.
    pub(crate) fn to_local_seconds(&self, utc_seconds: i64) -> (i64, bool) {
        let (bias, daylight) = self.bias_at(utc_seconds);
        (utc_seconds.saturating_sub(i64::from(bias) * 60), daylight)
    }

    /// Local to UTC seconds. `Ok(None)` is an invalid local time in the
    /// spring-forward gap; an ambiguous fall-back hour resolves to standard
    /// time, the documented choice for `TzSpecificLocalTimeToSystemTime`.
    pub(crate) fn to_utc_seconds(&self, local_seconds: i64) -> Option<i64> {
        let standard_utc =
            local_seconds.saturating_add(i64::from(self.bias + self.standard_bias) * 60);
        let standard_matches = {
            let (bias, daylight) = self.bias_at(standard_utc);
            !daylight && bias == self.bias + self.standard_bias
        };
        if standard_matches {
            return Some(standard_utc);
        }
        if self.has_daylight() {
            let daylight_utc =
                local_seconds.saturating_add(i64::from(self.bias + self.daylight_bias) * 60);
            let (bias, daylight) = self.bias_at(daylight_utc);
            if daylight && bias == self.bias + self.daylight_bias {
                return Some(daylight_utc);
            }
        }
        None
    }

    /// The structure for one year. `GetTimeZoneInformationForYear` returns
    /// the recurring rule itself (wYear zero, wDay an occurrence), not an
    /// absolute date: the requested year is only checked for applicability.
    pub(crate) fn for_year(&self, year: u16) -> Option<Self> {
        if !(1601..=9999).contains(&year) {
            return None;
        }
        if self.has_daylight() {
            for (date, daylight) in [(&self.standard_date, false), (&self.daylight_date, true)] {
                // An absolute rule applies only to its own year; the zone has
                // no transition to report for a different one.
                if date.year != 0 && date.year != year {
                    return None;
                }
                absolute_transition(date, i32::from(year), daylight)?;
            }
        }
        Some(self.clone())
    }
}

impl Default for TimeZone {
    fn default() -> Self {
        Self::utc()
    }
}

/// The per-session NLS state: the current zone and the guest's chosen
/// geolocation. UTC and the United States are the defaults, matching the
/// pre-existing runtime.
pub(crate) struct NlsState {
    pub time_zone: TimeZone,
    pub geo_id: u32,
}

impl Default for NlsState {
    fn default() -> Self {
        Self {
            time_zone: TimeZone::utc(),
            geo_id: 244, // United States
        }
    }
}

/// One catalogue entry: the public key name and its zone data.
pub(crate) struct ZoneEntry {
    pub key_name: &'static str,
    pub zone: fn() -> TimeZone,
}

fn utc_zone() -> TimeZone {
    TimeZone::utc()
}

fn pacific_zone() -> TimeZone {
    TimeZone {
        bias: 480,
        standard_name: "Pacific Standard Time".into(),
        // The documented United States rule: daylight saving ends on the
        // first Sunday in November and starts on the second Sunday in March.
        standard_date: relative(11, 0, 1, 2),
        standard_bias: 0,
        daylight_name: "Pacific Daylight Time".into(),
        daylight_date: relative(3, 0, 2, 2),
        daylight_bias: -60,
        key_name: "Pacific Standard Time".into(),
        daylight_disabled: false,
    }
}

fn central_europe_zone() -> TimeZone {
    TimeZone {
        bias: -60,
        standard_name: "Central Europe Standard Time".into(),
        standard_date: relative(10, 0, 5, 3),
        standard_bias: 0,
        daylight_name: "Central Europe Summer Time".into(),
        daylight_date: relative(3, 0, 5, 2),
        daylight_bias: -60,
        key_name: "Central Europe Standard Time".into(),
        daylight_disabled: false,
    }
}

fn romance_zone() -> TimeZone {
    TimeZone {
        bias: -60,
        standard_name: "Romance Standard Time".into(),
        standard_date: relative(10, 0, 5, 3),
        standard_bias: 0,
        daylight_name: "Romance Daylight Time".into(),
        daylight_date: relative(3, 0, 5, 2),
        daylight_bias: -60,
        key_name: "Romance Standard Time".into(),
        daylight_disabled: false,
    }
}

fn tokyo_zone() -> TimeZone {
    TimeZone {
        bias: -540,
        standard_name: "Tokyo Standard Time".into(),
        standard_date: SystemTime::ZERO,
        standard_bias: 0,
        daylight_name: "Tokyo Standard Time".into(),
        daylight_date: SystemTime::ZERO,
        daylight_bias: 0,
        key_name: "Tokyo Standard Time".into(),
        daylight_disabled: false,
    }
}

/// A relative transition rule: `month`, `weekday` (0 Sunday), occurrence
/// 1..=5 with 5 meaning the last, at `hour`:00.
const fn relative(month: u16, weekday: u16, occurrence: u16, hour: u16) -> SystemTime {
    SystemTime {
        year: 0,
        month,
        day_of_week: weekday,
        day: occurrence,
        hour,
        minute: 0,
        second: 0,
        millisecond: 0,
    }
}

/// The deterministic timezone catalogue, in `EnumDynamicTimeZoneInformation`
/// order.
pub(crate) const ZONES: [ZoneEntry; 5] = [
    ZoneEntry {
        key_name: "UTC",
        zone: utc_zone,
    },
    ZoneEntry {
        key_name: "Pacific Standard Time",
        zone: pacific_zone,
    },
    ZoneEntry {
        key_name: "Central Europe Standard Time",
        zone: central_europe_zone,
    },
    ZoneEntry {
        key_name: "Romance Standard Time",
        zone: romance_zone,
    },
    ZoneEntry {
        key_name: "Tokyo Standard Time",
        zone: tokyo_zone,
    },
];

pub(crate) fn zone_by_key(key: &str) -> Option<TimeZone> {
    ZONES
        .iter()
        .find(|entry| entry.key_name.eq_ignore_ascii_case(key))
        .map(|entry| (entry.zone)())
}

/// Read a `TIME_ZONE_INFORMATION` (172 bytes) or a
/// `DYNAMIC_TIME_ZONE_INFORMATION` (432 bytes). `dynamic` selects the key
/// name and disabled flag after the common prefix.
pub(crate) fn read_zone(
    memory: &GuestMemory,
    address: u64,
    dynamic: bool,
) -> Result<TimeZone, ExitReason> {
    let bias = read_i32(memory, address)?;
    let standard_name = read_fixed_name(memory, address + 4, 32)?;
    let standard_date = SystemTime::read(memory, address + 68)?;
    let standard_bias = read_i32(memory, address + 84)?;
    let daylight_name = read_fixed_name(memory, address + 88, 32)?;
    let daylight_date = SystemTime::read(memory, address + 152)?;
    let daylight_bias = read_i32(memory, address + 168)?;
    let (key_name, daylight_disabled) = if dynamic {
        (
            read_fixed_name(memory, address + 172, 128)?,
            memory
                .read_u8(address + 428)
                .map_err(ExitReason::MemoryFault)?
                != 0,
        )
    } else {
        (String::new(), false)
    };
    Ok(TimeZone {
        bias,
        standard_name,
        standard_date,
        standard_bias,
        daylight_name,
        daylight_date,
        daylight_bias,
        key_name,
        daylight_disabled,
    })
}

/// A fixed-size `WCHAR[N]` name, terminated or filling the field.
fn read_fixed_name(memory: &GuestMemory, address: u64, units: usize) -> Result<String, ExitReason> {
    let mut text = Vec::with_capacity(units);
    for index in 0..units {
        let unit = memory
            .read_u16(address + index as u64 * 2)
            .map_err(ExitReason::MemoryFault)?;
        if unit == 0 {
            break;
        }
        text.push(unit);
    }
    Ok(String::from_utf16_lossy(&text))
}

fn read_i32(memory: &GuestMemory, address: u64) -> Result<i32, ExitReason> {
    Ok(memory.read_u32(address).map_err(ExitReason::MemoryFault)? as i32)
}

fn write_i32(memory: &mut GuestMemory, address: u64, value: i32) -> Result<(), ExitReason> {
    memory
        .write_u32(address, value as u32)
        .map_err(ExitReason::MemoryFault)
}

fn write_fixed_name(
    memory: &mut GuestMemory,
    address: u64,
    units: usize,
    text: &str,
) -> Result<(), ExitReason> {
    let encoded: Vec<u16> = text.encode_utf16().take(units - 1).collect();
    for index in 0..units {
        let unit = encoded.get(index).copied().unwrap_or(0);
        memory
            .write_u16(address + index as u64 * 2, unit)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(())
}

/// Write `TIME_ZONE_INFORMATION`.
pub(crate) fn write_zone(
    memory: &mut GuestMemory,
    address: u64,
    zone: &TimeZone,
) -> Result<(), ExitReason> {
    write_i32(memory, address, zone.bias)?;
    write_fixed_name(memory, address + 4, 32, &zone.standard_name)?;
    zone.standard_date.write(memory, address + 68)?;
    write_i32(memory, address + 84, zone.standard_bias)?;
    write_fixed_name(memory, address + 88, 32, &zone.daylight_name)?;
    zone.daylight_date.write(memory, address + 152)?;
    write_i32(memory, address + 168, zone.daylight_bias)?;
    Ok(())
}

/// Write `DYNAMIC_TIME_ZONE_INFORMATION`.
pub(crate) fn write_dynamic_zone(
    memory: &mut GuestMemory,
    address: u64,
    zone: &TimeZone,
) -> Result<(), ExitReason> {
    write_zone(memory, address, zone)?;
    write_fixed_name(memory, address + 172, 128, &zone.key_name)?;
    memory
        .write_u8(address + 428, u8::from(zone.daylight_disabled))
        .map_err(ExitReason::MemoryFault)?;
    // The structure has three trailing padding bytes; zero them so a guest
    // comparing two structures sees deterministic bytes.
    for offset in 429..432 {
        memory
            .write_u8(address + offset, 0)
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(())
}

/// Validate a guest-supplied zone exactly as far as the conversion engine
/// depends on it. Names are already bounded; the biases and dates are the
/// parts that could produce nonsense.
pub(crate) fn validate_zone(zone: &TimeZone) -> bool {
    let bias_ok = |bias: i32| (-1440..=1440).contains(&bias);
    if !bias_ok(zone.bias) || !bias_ok(zone.standard_bias) || !bias_ok(zone.daylight_bias) {
        return false;
    }
    if zone.standard_date.month == 0 && zone.daylight_date.month != 0 {
        return false;
    }
    if zone.standard_date.month != 0 && zone.daylight_date.month == 0 {
        return false;
    }
    for date in [zone.standard_date, zone.daylight_date] {
        if date.month == 0 {
            continue;
        }
        if !(1..=12).contains(&date.month) {
            return false;
        }
        if date.day == 0 || date.hour > 23 || date.minute > 59 || date.second > 59 {
            return false;
        }
        if date.year == 0 {
            if date.day_of_week > 6 || date.day > 5 {
                return false;
            }
        } else if !date.valid() {
            return false;
        }
    }
    true
}

/// The UTC instant of a transition rule in a given year.
fn transition_utc(rule: &SystemTime, year: i32, preceding_bias: i32) -> Option<i64> {
    let absolute = absolute_transition(rule, year, false)?;
    let local = system_time_seconds(absolute)?;
    Some(local.saturating_add(i64::from(preceding_bias) * 60))
}

/// The absolute local `SYSTEMTIME` of a rule in `year`. `daylight_rule`
/// is unused except to document which rule is being resolved; both use the
/// same occurrence arithmetic.
fn absolute_transition(rule: &SystemTime, year: i32, _daylight_rule: bool) -> Option<SystemTime> {
    if rule.month == 0 || !(1..=12).contains(&rule.month) {
        return None;
    }
    if rule.year != 0 {
        let mut absolute = *rule;
        absolute.day_of_week = weekday(rule.year, rule.month, rule.day)?;
        return absolute.valid().then_some(absolute);
    }
    if rule.day_of_week > 6 || !(1..=5).contains(&rule.day) {
        return None;
    }
    let year = u16::try_from(year).ok()?;
    let month = rule.month;
    let days = days_in_month(year, month);
    let first_weekday = weekday(year, month, 1)?;
    let offset = (rule.day_of_week + 7 - first_weekday) % 7;
    let mut day = 1 + offset + (rule.day - 1) * 7;
    if rule.day == 5 {
        // The last occurrence: walk to the final fitting week, stepping back
        // when the fifth nominal occurrence falls past the month's end.
        while day + 7 <= days {
            day += 7;
        }
        while day > days {
            day -= 7;
        }
    }
    if day > days {
        return None;
    }
    Some(SystemTime {
        year,
        month,
        day_of_week: weekday(year, month, day)?,
        day,
        hour: rule.hour,
        minute: rule.minute,
        second: rule.second,
        millisecond: rule.millisecond,
    })
}

pub(crate) fn is_leap_year(year: u16) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

pub(crate) fn days_in_month(year: u16, month: u16) -> u16 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// The weekday of a Gregorian date, 0 = Sunday. `None` for an invalid date.
pub(crate) fn weekday(year: u16, month: u16, day: u16) -> Option<u16> {
    if year == 0 || !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let days = days_from_civil(i32::from(year), u32::from(month), u32::from(day));
    Some(((days + 4).rem_euclid(7)) as u16)
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar, Howard
/// Hinnant's public civil-calendar algorithm.
pub(crate) fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year } as i64;
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = (i64::from(month) + 9) % 12;
    let day_of_year = (153 * month_prime + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The inverse of [`days_from_civil`].
pub(crate) fn civil_from_days(days: i64) -> (i32, u16, u16) {
    let days = days + 719_468;
    let era = if days >= 0 { days } else { days - 146_096 } / 146_097;
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    (
        (year + i64::from(month <= 2)) as i32,
        month as u16,
        day as u16,
    )
}

/// A `SYSTEMTIME` interpreted as UTC to seconds since the Unix epoch.
pub(crate) fn system_time_seconds(time: SystemTime) -> Option<i64> {
    if !time.valid() {
        return None;
    }
    Some(
        days_from_civil(
            i32::from(time.year),
            u32::from(time.month),
            u32::from(time.day),
        ) * 86_400
            + i64::from(time.hour) * 3600
            + i64::from(time.minute) * 60
            + i64::from(time.second),
    )
}

/// Seconds since the Unix epoch from a FILETIME value.
pub(crate) fn filetime_seconds(filetime: u64) -> Option<i64> {
    let ticks = i128::from(filetime) - i128::from(FILETIME_UNIX_EPOCH);
    let seconds = ticks.div_euclid(10_000_000);
    i64::try_from(seconds).ok()
}

/// A `SYSTEMTIME` from seconds since the Unix epoch, with the weekday
/// computed from the date.
pub(crate) fn system_time_from_seconds(seconds: i64) -> Option<SystemTime> {
    let days = seconds.div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    if !(1..=9999).contains(&year) {
        return None;
    }
    let mut remaining = seconds.rem_euclid(86_400);
    let hour = remaining / 3600;
    remaining %= 3600;
    let minute = remaining / 60;
    let second = remaining % 60;
    Some(SystemTime {
        year: year as u16,
        month,
        day_of_week: weekday(year as u16, month, day)?,
        day,
        hour: hour as u16,
        minute: minute as u16,
        second: second as u16,
        millisecond: 0,
    })
}

/// The UTC `SYSTEMTIME` of the injected guest clock. The clock's
/// `initial_filetime` is the documented `GetSystemTimeAsFileTime` value; a
/// test can therefore pin the timezone state deterministically.
pub(crate) fn current_utc(state: &crate::services::ServicesState) -> SystemTime {
    let filetime = state.clock.now_filetime();
    filetime_seconds(filetime)
        .and_then(system_time_from_seconds)
        .unwrap_or(SystemTime {
            year: 1601,
            month: 1,
            day_of_week: 1,
            day: 1,
            hour: 0,
            minute: 0,
            second: 0,
            millisecond: 0,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paris() -> TimeZone {
        romance_zone()
    }

    #[test]
    fn unix_epoch_is_thursday_and_round_trips() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(weekday(1970, 1, 1), Some(4));
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2023, 2), 28);
        let leap = system_time_seconds(SystemTime {
            year: 2024,
            month: 2,
            day: 29,
            hour: 12,
            minute: 0,
            second: 0,
            ..SystemTime::ZERO
        })
        .unwrap();
        let back = system_time_from_seconds(leap).unwrap();
        assert_eq!(back.year, 2024);
        assert_eq!(back.month, 2);
        assert_eq!(back.day, 29);
        assert_eq!(back.day_of_week, 4, "2024-02-29 was a Thursday");
    }

    #[test]
    fn romance_zone_switches_on_the_last_sunday() {
        let zone = paris();
        assert!(zone.has_daylight());
        // 2024-03-31 01:00 UTC is the Paris spring transition.
        let start = days_from_civil(2024, 3, 31) * 86_400 + 3600;
        assert!(!zone.in_daylight(start - 1, 2024));
        assert!(zone.in_daylight(start, 2024));
        // 2024-10-27 01:00 UTC is the autumn transition.
        let end = days_from_civil(2024, 10, 27) * 86_400 + 3600;
        assert!(zone.in_daylight(end - 1, 2024));
        assert!(!zone.in_daylight(end, 2024));
        // Winter is UTC+1, summer UTC+2.
        let winter = system_time_seconds(SystemTime {
            year: 2024,
            month: 1,
            day: 15,
            hour: 12,
            ..SystemTime::ZERO
        })
        .unwrap();
        assert_eq!(zone.to_local_seconds(winter).0 - winter, 3600);
        let summer = system_time_seconds(SystemTime {
            year: 2024,
            month: 7,
            day: 15,
            hour: 12,
            ..SystemTime::ZERO
        })
        .unwrap();
        assert_eq!(zone.to_local_seconds(summer).0 - summer, 7200);
    }

    #[test]
    fn pacific_zone_uses_second_sunday_in_march() {
        let zone = pacific_zone();
        // 2024-03-10 10:00 UTC.
        let start = days_from_civil(2024, 3, 10) * 86_400 + 10 * 3600;
        assert!(!zone.in_daylight(start - 1, 2024));
        assert!(zone.in_daylight(start, 2024));
        let winter = system_time_seconds(SystemTime {
            year: 2024,
            month: 12,
            day: 1,
            hour: 12,
            ..SystemTime::ZERO
        })
        .unwrap();
        assert_eq!(zone.bias_at(winter).0, 480);
        let summer = system_time_seconds(SystemTime {
            year: 2024,
            month: 6,
            day: 1,
            hour: 12,
            ..SystemTime::ZERO
        })
        .unwrap();
        assert_eq!(zone.bias_at(summer).0, 420);
    }

    #[test]
    fn local_to_utc_rejects_the_spring_gap() {
        let zone = paris();
        // 2024-03-31 02:30 local does not exist: the clocks jump 02:00->03:00.
        let gap = days_from_civil(2024, 3, 31) * 86_400 + 2 * 3600 + 1800;
        assert_eq!(zone.to_utc_seconds(gap), None);
        // The ambiguous 2024-10-27 02:30 resolves to standard time (UTC+1).
        let ambiguous = days_from_civil(2024, 10, 27) * 86_400 + 2 * 3600 + 1800;
        let utc = zone.to_utc_seconds(ambiguous).unwrap();
        assert_eq!(utc, ambiguous - 3600);
    }

    #[test]
    fn for_year_keeps_the_recurring_rule() {
        let zone = paris().for_year(2024).unwrap();
        assert_eq!(zone.standard_date.year, 0);
        assert_eq!(zone.standard_date.month, 10);
        assert_eq!(zone.standard_date.day, 5);
        assert_eq!(zone.daylight_date.month, 3);
        assert_eq!(zone.daylight_date.day, 5);
    }

    #[test]
    fn timezone_catalogue_is_orderly_and_round_trips() {
        for entry in &ZONES {
            let zone = (entry.zone)();
            assert_eq!(zone.key_name, entry.key_name);
            assert!(validate_zone(&zone));
            assert_eq!(zone_by_key(entry.key_name).unwrap().key_name, zone.key_name);
        }
        assert_eq!(ZONES.len(), 5);
    }
}
