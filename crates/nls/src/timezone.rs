// SPDX-License-Identifier: GPL-3.0-or-later
//! Deterministic Gregorian transition model for seven public Windows zone
//! names. Rules are civic-time schedules for representative regions, not a
//! copy of the Windows registry. See IANA tzdb rule descriptions for US,
//! EU and Australia (https://data.iana.org/time-zones/tz-link.html).
//! US rules changed in 2007 under the Energy Policy Act of 2005. EU rules
//! follow Council Directive 2000/84/EC. Sydney follows NSW daylight saving
//! schedules, including the Sydney Olympics and 2006 Commonwealth Games.
//! Future years carry forward current legislation; later changes are unknown.
//! Transition structure and reverse-conversion policies:
//! https://learn.microsoft.com/en-us/windows/win32/api/timezoneapi/ns-timezoneapi-time_zone_information
//! https://learn.microsoft.com/en-us/windows/win32/api/timezoneapi/nf-timezoneapi-tzspecificlocaltimetosystemtime
//! https://learn.microsoft.com/en-us/windows/win32/api/timezoneapi/nf-timezoneapi-tzspecificlocaltimetosystemtimeex
use crate::NlsError;

pub type SystemTime = [u16; 8];
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ZoneRule {
    pub bias: i32,
    pub standard_bias: i32,
    pub daylight_bias: i32,
    pub standard_date: SystemTime,
    pub daylight_date: SystemTime,
    pub standard_name: String,
    pub daylight_name: String,
}

pub const ZONES: &[&str] = &[
    "UTC",
    "Pacific Standard Time",
    "Eastern Standard Time",
    "Central European Standard Time",
    "GMT Standard Time",
    "Tokyo Standard Time",
    "AUS Eastern Standard Time",
];

fn relative(month: u16, week: u16, hour: u16) -> SystemTime {
    [0, month, 0, week, hour, 0, 0, 0]
}

pub fn zone_for_year(name: &str, year: u16) -> Result<ZoneRule, NlsError> {
    if !(1601..=9999).contains(&year) {
        return Err(NlsError::InvalidTime);
    }
    let index = ZONES
        .iter()
        .position(|zone| zone.eq_ignore_ascii_case(name))
        .ok_or(NlsError::InvalidName)?;
    let (bias, daylight_name, daylight_date, standard_date) = match index {
        0 => (0, "UTC", [0; 8], [0; 8]),
        1 | 2 => {
            let (start, end) = if year >= 2007 {
                (relative(3, 2, 2), relative(11, 1, 2))
            } else {
                (relative(4, 1, 2), relative(10, 5, 2))
            };
            if index == 1 {
                (480, "Pacific Daylight Time", start, end)
            } else {
                (300, "Eastern Daylight Time", start, end)
            }
        }
        3 => (
            -60,
            "Central European Daylight Time",
            relative(3, 5, 2),
            relative(10, 5, 3),
        ),
        4 => (
            0,
            "GMT Daylight Time",
            relative(3, 5, 1),
            relative(10, 5, 2),
        ),
        5 => (-540, "Tokyo Standard Time", [0; 8], [0; 8]),
        6 => {
            let start = if year == 2000 {
                relative(8, 5, 2)
            } else if year >= 2008 {
                relative(10, 1, 2)
            } else {
                relative(10, 5, 2)
            };
            let end = if year >= 2008 || year == 2006 {
                relative(4, 1, 3)
            } else {
                relative(3, 5, 3)
            };
            (-600, "AUS Eastern Daylight Time", start, end)
        }
        _ => return Err(NlsError::InvalidName),
    };
    if daylight_date[1] != 0 && !(1999..=2035).contains(&year) {
        return Err(NlsError::Unsupported);
    }
    Ok(ZoneRule {
        bias,
        standard_bias: 0,
        daylight_bias: if daylight_date[1] == 0 { 0 } else { -60 },
        standard_name: ZONES[index].into(),
        daylight_name: daylight_name.into(),
        standard_date,
        daylight_date,
    })
}
const DAY: i64 = 86_400_000;
const MINUTE: i64 = 60_000;
fn leap(y: u16) -> bool {
    y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400))
}
fn month_days(y: u16, m: u16) -> u16 {
    match m {
        2 => 28 + u16::from(leap(y)),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}
fn days_before_year(y: u16) -> i64 {
    let y = i64::from(y) - 1;
    365 * y + y / 4 - y / 100 + y / 400
}
fn validate_clock(t: SystemTime) -> bool {
    t[4] <= 23 && t[5] <= 59 && t[6] <= 59 && t[7] <= 999
}
fn scalar(t: SystemTime) -> Result<i64, NlsError> {
    let [y, m, _, d, h, min, s, ms] = t;
    if !(1601..=9999).contains(&y)
        || !(1..=12).contains(&m)
        || !(1..=month_days(y, m)).contains(&d)
        || !validate_clock(t)
    {
        return Err(NlsError::InvalidTime);
    }
    let days = days_before_year(y) - days_before_year(1601)
        + (1..m).map(|m| i64::from(month_days(y, m))).sum::<i64>()
        + i64::from(d)
        - 1;
    Ok(days * DAY
        + i64::from(h) * 3_600_000
        + i64::from(min) * MINUTE
        + i64::from(s) * 1000
        + i64::from(ms))
}
fn from_scalar(t: i64) -> Result<SystemTime, NlsError> {
    let mut days = t.div_euclid(DAY);
    if days < 0 || days >= days_before_year(10000) - days_before_year(1601) {
        return Err(NlsError::InvalidTime);
    }
    let weekday = ((days + 1) % 7) as u16;
    let mut low = 1601;
    let mut high = 10000;
    while low + 1 < high {
        let mid = (low + high) / 2;
        if days_before_year(mid) - days_before_year(1601) <= days {
            low = mid;
        } else {
            high = mid;
        }
    }
    days -= days_before_year(low) - days_before_year(1601);
    let mut month = 1;
    while days >= i64::from(month_days(low, month)) {
        days -= i64::from(month_days(low, month));
        month += 1;
    }
    let day = (days + 1) as u16;
    let rem = t.rem_euclid(DAY);
    Ok([
        low,
        month,
        weekday,
        day,
        (rem / 3_600_000) as u16,
        ((rem / MINUTE) % 60) as u16,
        ((rem / 1000) % 60) as u16,
        (rem % 1000) as u16,
    ])
}
fn transition(t: SystemTime, year: u16) -> Result<i64, NlsError> {
    if t[0] != 0 {
        return scalar(t);
    }
    if !(1..=12).contains(&t[1]) || t[2] > 6 || !(1..=5).contains(&t[3]) || !validate_clock(t) {
        return Err(NlsError::InvalidTime);
    }
    let mut date = t;
    date[0] = year;
    date[3] = 1;
    let first = from_scalar(scalar(date)?)?[2];
    let mut day = 1 + (t[2] + 7 - first) % 7 + 7 * (t[3] - 1);
    if day > month_days(year, t[1]) {
        day -= 7;
    }
    date[3] = day;
    scalar(date)
}
fn offset(bias: i32, adjust: i32) -> Result<i64, NlsError> {
    let total = i64::from(bias) + i64::from(adjust);
    if !(-1440..=1440).contains(&total) {
        return Err(NlsError::InvalidParameter);
    }
    Ok(total * MINUTE)
}
pub fn validate_rule(rule: &ZoneRule) -> Result<(), NlsError> {
    offset(rule.bias, 0)?;
    if rule.standard_date[1] == 0 && rule.daylight_date[1] == 0 {
        return Ok(());
    }
    let standard = offset(rule.bias, rule.standard_bias)?;
    let daylight = offset(rule.bias, rule.daylight_bias)?;
    if rule.standard_date[1] == 0 || rule.daylight_date[1] == 0 {
        return Err(NlsError::InvalidTime);
    }
    if (rule.standard_date[0] == 0) != (rule.daylight_date[0] == 0) {
        return Err(NlsError::InvalidTime);
    }
    let start_local = transition(rule.daylight_date, 2000)?;
    let end_local = transition(rule.standard_date, 2000)?;
    let start = start_local + standard;
    let end = end_local + daylight;
    if start_local == end_local || start == end || (rule.daylight_date[0] != 0 && start > end) {
        return Err(NlsError::InvalidTime);
    }
    Ok(())
}
pub fn daylight_at_utc(utc: SystemTime, rule: &ZoneRule) -> Result<bool, NlsError> {
    validate_rule(rule)?;
    let t = scalar(utc)?;
    if rule.standard_date[1] == 0 {
        return Ok(false);
    }
    let standard = offset(rule.bias, rule.standard_bias)?;
    let daylight = offset(rule.bias, rule.daylight_bias)?;
    let local_year = from_scalar(t - standard)?[0];
    let start_local = transition(rule.daylight_date, local_year)?;
    let end_local = transition(rule.standard_date, local_year)?;
    let start = start_local + standard;
    let end = end_local + daylight;
    if start_local == end_local || start == end {
        return Err(NlsError::InvalidTime);
    }
    if rule.daylight_date[0] != 0 {
        // Absolute dates describe a single interval, unlike recurring relative rules.
        if start >= end {
            return Err(NlsError::InvalidTime);
        }
        return Ok(start <= t && t < end);
    }
    Ok(if start < end {
        start <= t && t < end
    } else {
        t >= start || t < end
    })
}
pub fn utc_to_local(utc: SystemTime, rule: &ZoneRule) -> Result<SystemTime, NlsError> {
    let dst = daylight_at_utc(utc, rule)?;
    let adjust = if rule.standard_date[1] == 0 {
        0
    } else if dst {
        rule.daylight_bias
    } else {
        rule.standard_bias
    };
    from_scalar(scalar(utc)? - offset(rule.bias, adjust)?)
}
/// Win32's non-Ex function chooses daylight bias for both overlap and gap.
pub fn local_to_utc(local: SystemTime, rule: &ZoneRule) -> Result<SystemTime, NlsError> {
    local_to_utc_with_gap_policy(local, rule, false)
}

/// The Ex function chooses daylight bias for an overlap and standard bias
/// for a gap, as documented by Microsoft (timezoneapi.h, 2025-12-18).
pub fn local_to_utc_ex(local: SystemTime, rule: &ZoneRule) -> Result<SystemTime, NlsError> {
    local_to_utc_with_gap_policy(local, rule, true)
}

fn local_to_utc_with_gap_policy(
    local: SystemTime,
    rule: &ZoneRule,
    standard_gap: bool,
) -> Result<SystemTime, NlsError> {
    validate_rule(rule)?;
    let t = scalar(local)?;
    if rule.standard_date[1] == 0 {
        return from_scalar(t + offset(rule.bias, 0)?);
    }
    // A repeated wall-clock time resolves to daylight. If neither candidate
    // round-trips, the local time was skipped, and the API chooses its bias.
    for adjust in [rule.daylight_bias, rule.standard_bias] {
        let candidate = from_scalar(t + offset(rule.bias, adjust)?)?;
        if scalar(utc_to_local(candidate, rule)?)? == t {
            return Ok(candidate);
        }
    }
    let gap_bias = if standard_gap {
        rule.standard_bias
    } else {
        rule.daylight_bias
    };
    from_scalar(t + offset(rule.bias, gap_bias)?)
}

pub fn utc_to_local_named(utc: SystemTime, name: &str) -> Result<SystemTime, NlsError> {
    let mut rule = zone_for_year(name, utc[0])?;
    let local = utc_to_local(utc, &rule)?;
    if local[0] != utc[0] {
        rule = zone_for_year(name, local[0])?;
        return utc_to_local(utc, &rule);
    }
    Ok(local)
}
pub fn local_to_utc_named(local: SystemTime, name: &str) -> Result<SystemTime, NlsError> {
    local_to_utc_ex(local, &zone_for_year(name, local[0])?)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn us_spring_gap_and_autumn_overlap() {
        let p = zone_for_year("Pacific Standard Time", 2024).unwrap();
        assert_eq!(
            utc_to_local([2024, 3, 0, 10, 9, 59, 59, 0], &p).unwrap(),
            [2024, 3, 0, 10, 1, 59, 59, 0]
        );
        assert_eq!(
            utc_to_local([2024, 3, 0, 10, 10, 0, 0, 0], &p).unwrap(),
            [2024, 3, 0, 10, 3, 0, 0, 0]
        );
        assert_eq!(
            local_to_utc([2024, 3, 0, 10, 2, 30, 0, 0], &p).unwrap(),
            [2024, 3, 0, 10, 9, 30, 0, 0]
        );
        assert_eq!(
            local_to_utc([2024, 11, 0, 3, 1, 30, 0, 0], &p).unwrap(),
            [2024, 11, 0, 3, 8, 30, 0, 0]
        );
        assert_eq!(
            local_to_utc_ex([2024, 3, 0, 10, 2, 30, 0, 0], &p).unwrap(),
            [2024, 3, 0, 10, 10, 30, 0, 0]
        );
        let p = zone_for_year("Pacific Standard Time", 2006).unwrap();
        assert_eq!(
            utc_to_local([2006, 3, 0, 12, 12, 0, 0, 0], &p).unwrap()[4],
            4
        );
    }
    #[test]
    fn malformed_transition_replay() {
        let mut rule = zone_for_year("Pacific Standard Time", 2024).unwrap();
        let mut random = 0xb91f_00aeu32;
        for _ in 0..10_000 {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let field = (random >> 16) as usize % 8;
            // Deliberately exceed the maximum allowed value of the chosen
            // field without overflowing the test mutation itself.
            let limits = [10000, 13, 7, 6, 24, 60, 60, 1000];
            let mut date = [0, 3, 0, 2, 2, 0, 0, 0];
            date[field] = limits[field] + ((random >> 24) as u16);
            rule.daylight_date = date;
            assert!(validate_rule(&rule).is_err());
        }
    }

    #[test]
    fn absolute_transition_and_fixed_offset() {
        let mut rule = zone_for_year("UTC", 2024).unwrap();
        rule.bias = 300;
        rule.standard_bias = 42;
        rule.daylight_bias = -60;
        assert_eq!(
            utc_to_local([2024, 1, 0, 1, 5, 30, 0, 0], &rule).unwrap(),
            [2024, 1, 1, 1, 0, 30, 0, 0]
        );
        rule.standard_bias = 0;
        rule.daylight_date = [2024, 2, 0, 29, 2, 0, 0, 0];
        rule.standard_date = [2024, 6, 0, 1, 2, 0, 0, 0];
        assert_eq!(
            utc_to_local([2024, 2, 0, 29, 7, 0, 0, 0], &rule).unwrap(),
            [2024, 2, 4, 29, 3, 0, 0, 0]
        );
        assert!(!daylight_at_utc([2025, 4, 0, 1, 12, 0, 0, 0], &rule).unwrap());
        rule.daylight_date = [2023, 2, 0, 29, 2, 0, 0, 0];
        assert_eq!(validate_rule(&rule), Err(NlsError::InvalidTime));
        rule.daylight_date = [2024, 7, 0, 1, 2, 0, 0, 0];
        assert_eq!(validate_rule(&rule), Err(NlsError::InvalidTime));
        rule.daylight_date = [2024, 6, 0, 1, 1, 0, 0, 0];
        // Start at 06:00 UTC and end at 06:00 UTC because the daylight
        // transition back uses the daylight bias.
        assert_eq!(validate_rule(&rule), Err(NlsError::InvalidTime));
    }

    #[test]
    fn relative_transitions_may_coincide_in_some_years() {
        let mut rule = zone_for_year("Pacific Standard Time", 2024).unwrap();
        rule.daylight_date = [0, 4, 0, 4, 2, 0, 0, 0];
        rule.standard_date = [0, 4, 0, 5, 3, 0, 0, 0];
        // In April 2000, the fourth and last Sundays were April 23 and 30.
        assert_eq!(validate_rule(&rule), Ok(()));
        // In April 2021 both were April 25, and the biases align both
        // transitions at 10:00 UTC. There is no valid DST interval.
        assert_eq!(
            daylight_at_utc([2021, 4, 0, 25, 10, 0, 0, 0], &rule),
            Err(NlsError::InvalidTime)
        );
    }

    #[test]
    fn sydney_and_tokyo() {
        let s = zone_for_year("AUS Eastern Standard Time", 2024).unwrap();
        assert_eq!(
            utc_to_local([2024, 1, 0, 1, 0, 0, 0, 0], &s).unwrap(),
            [2024, 1, 1, 1, 11, 0, 0, 0]
        );
        assert_eq!(
            utc_to_local([2024, 7, 0, 1, 0, 0, 0, 0], &s).unwrap()[4],
            10
        );
        assert_eq!(
            utc_to_local_named([2024, 2, 0, 29, 18, 0, 0, 0], "Tokyo Standard Time").unwrap(),
            [2024, 3, 5, 1, 3, 0, 0, 0]
        );
        assert_eq!(
            utc_to_local_named([2000, 8, 0, 28, 0, 0, 0, 0], "AUS Eastern Standard Time").unwrap()
                [4],
            11
        );
    }
}
