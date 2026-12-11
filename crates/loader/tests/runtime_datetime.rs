// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded en-US `GetDateFormatEx` and `GetTimeFormatEx` calls from translated
//! guest code. Expected strings come from the public format-picture
//! documentation and the caller-supplied `SYSTEMTIME`, not from the handlers.

mod support;

use std::sync::Arc;

use support::{Guest, SCRATCH};
use xenora_loader::services::{MockClock, ServicesState};

const DATE_API: &str = "api-ms-win-core-datetime-l1-1-1.dll";
const IMPORTS: &[(&str, &str)] = &[
    ("kernel32.dll", "GetLastError"),
    (DATE_API, "GetDateFormatEx"),
    (DATE_API, "GetTimeFormatEx"),
];

const ERROR_INVALID_PARAMETER: u64 = 87;
const ERROR_INSUFFICIENT_BUFFER: u64 = 122;
const ERROR_INVALID_FLAGS: u64 = 1004;
const LOCALE_NOUSEROVERRIDE: u64 = 0x8000_0000;
const DATE_SHORTDATE: u64 = 0x0000_0001;
const DATE_LONGDATE: u64 = 0x0000_0002;
const DATE_USE_ALT_CALENDAR: u64 = 0x0000_0004;
const DATE_YEARMONTH: u64 = 0x0000_0008;
const DATE_LTRREADING: u64 = 0x0000_0010;
const DATE_RTLREADING: u64 = 0x0000_0020;
const DATE_AUTOLAYOUT: u64 = 0x0000_0040;
const DATE_MONTHDAY: u64 = 0x0000_0080;
const TIME_NOMINUTESORSECONDS: u64 = 0x0000_0001;
const TIME_NOSECONDS: u64 = 0x0000_0002;
const TIME_NOTIMEMARKER: u64 = 0x0000_0004;
const TIME_FORCE24HOURFORMAT: u64 = 0x0000_0008;

const TIME: u64 = SCRATCH + 0x100;
const TEXT: u64 = SCRATCH + 0x200;
const PICTURE: u64 = SCRATCH + 0x300;
const LOCALE: u64 = SCRATCH + 0x400;
const CALENDAR: u64 = SCRATCH + 0x500;

/// 2024-02-29T13:04:05Z as a Windows file time: 100-nanosecond intervals
/// since 1601-01-01. Derived from the Gregorian calendar, not from the
/// formatter under test.
const FILETIME_2024_02_29_130405: u64 = 133_536_854_450_000_000;

fn system_time(guest: &mut Guest, fields: [u16; 8]) {
    for (index, field) in fields.into_iter().enumerate() {
        guest
            .memory
            .write_u16(TIME + index as u64 * 2, field)
            .unwrap();
    }
}

fn wide_at(guest: &mut Guest, address: u64, text: &str) {
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    guest.memory.write_bytes(address, &bytes).unwrap();
}

fn string_at(guest: &Guest, address: u64) -> String {
    let units: Vec<u16> = (0..64)
        .map(|index| guest.u16_at(address + index * 2))
        .take_while(|unit| *unit != 0)
        .collect();
    String::from_utf16(&units).unwrap()
}

fn date(guest: &mut Guest, flags: u64, picture: u64, buffer: u64, capacity: u64) -> u64 {
    date_at(guest, TIME, flags, picture, buffer, capacity)
}

fn date_at(
    guest: &mut Guest,
    time: u64,
    flags: u64,
    picture: u64,
    buffer: u64,
    capacity: u64,
) -> u64 {
    guest.call(
        "GetDateFormatEx",
        &[LOCALE, flags, time, picture, buffer, capacity, 0],
    )
}

fn time(guest: &mut Guest, flags: u64, picture: u64, buffer: u64, capacity: u64) -> u64 {
    time_at(guest, TIME, flags, picture, buffer, capacity)
}

fn time_at(
    guest: &mut Guest,
    time: u64,
    flags: u64,
    picture: u64,
    buffer: u64,
    capacity: u64,
) -> u64 {
    guest.call(
        "GetTimeFormatEx",
        &[LOCALE, flags, time, picture, buffer, capacity],
    )
}

#[test]
fn date_uses_the_numeric_short_picture_and_reports_its_size() {
    let mut guest = Guest::new(IMPORTS, &[]);
    wide_at(&mut guest, LOCALE, "en-US");
    system_time(&mut guest, [2024, 2, 4, 29, 13, 5, 7, 250]);

    // cchDate 0 asks for the required count, including the terminator, and
    // leaves the caller's buffer alone.
    for index in 0..8 {
        guest.memory.write_u8(TEXT + index, 0xAA).unwrap();
    }
    assert_eq!(date(&mut guest, 0, 0, TEXT, 0), 10);
    assert_eq!(guest.memory.read_u8(TEXT).unwrap(), 0xAA);

    assert_eq!(date(&mut guest, 0, 0, TEXT, 10), 10);
    assert_eq!(string_at(&guest, TEXT), "2/29/2024");
    assert_eq!(guest.u16_at(TEXT + 18), 0);

    // One unit short is a documented ERROR_INSUFFICIENT_BUFFER failure.
    assert_eq!(date(&mut guest, 0, 0, TEXT, 9), 0);
    assert_eq!(guest.error(), ERROR_INSUFFICIENT_BUFFER);
}

#[test]
fn explicit_pictures_are_formatted_with_quotes_and_escapes() {
    let mut guest = Guest::new(IMPORTS, &[]);
    system_time(&mut guest, [2024, 2, 4, 29, 13, 5, 7, 250]);
    wide_at(&mut guest, PICTURE, "yyyy'-'MM'-'dd");
    assert_eq!(date(&mut guest, 0, PICTURE, TEXT, 16), 11);
    assert_eq!(string_at(&guest, TEXT), "2024-02-29");

    // A backslash escapes the next unit. A quote inside a quoted literal is
    // doubled, as in the public GetDateFormatEx documentation.
    wide_at(&mut guest, PICTURE, "yyyy\\/MM");
    assert_eq!(date(&mut guest, 0, PICTURE, TEXT, 16), 8);
    assert_eq!(string_at(&guest, TEXT), "2024/02");

    wide_at(&mut guest, PICTURE, "MM ''''yy");
    assert_eq!(date(&mut guest, 0, PICTURE, TEXT, 16), 7);
    assert_eq!(string_at(&guest, TEXT), "02 '24");

    // LOCALE_NOUSEROVERRIDE is legal only when the caller asks for the
    // locale's default picture; supplying a picture makes it an invalid flag.
    assert_eq!(
        date(&mut guest, LOCALE_NOUSEROVERRIDE, PICTURE, TEXT, 16),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_FLAGS);
}

#[test]
fn weekday_and_month_names_are_computed_from_the_date() {
    let mut guest = Guest::new(IMPORTS, &[]);
    // The caller's wDayOfWeek is deliberately Sunday: the public remarks say an
    // incorrect day of week is corrected and reported as no error.
    system_time(&mut guest, [2024, 2, 0, 29, 13, 5, 7, 250]);
    wide_at(&mut guest, LOCALE, "en-US");

    // Thursday, 29 February 2024. "Thursday on 2024/02/29" is 22 units plus
    // the terminator.
    wide_at(&mut guest, PICTURE, "dddd 'on' yyyy/MM/dd");
    assert_eq!(date(&mut guest, 0, PICTURE, TEXT, 23), 23);
    assert_eq!(string_at(&guest, TEXT), "Thursday on 2024/02/29");

    // The documented example picture shape: abbreviated day and month.
    wide_at(&mut guest, PICTURE, "ddd',' MMM dd yy");
    assert_eq!(date(&mut guest, 0, PICTURE, TEXT, 32), 15);
    assert_eq!(string_at(&guest, TEXT), "Thu, Feb 29 24");

    wide_at(&mut guest, PICTURE, "MMMM d, yyyy");
    assert_eq!(date(&mut guest, 0, PICTURE, TEXT, 32), 18);
    assert_eq!(string_at(&guest, TEXT), "February 29, 2024");

    // More than four day pictures default to the full name, more than four
    // month pictures to the full month name.
    wide_at(&mut guest, PICTURE, "dddddd MMMMMM");
    assert_eq!(date(&mut guest, 0, PICTURE, TEXT, 32), 18);
    assert_eq!(string_at(&guest, TEXT), "Thursday February");

    // `y` is read as `yy`, `yyy` as `yyyy`, and five or more year pictures
    // behave as `yyyy`.
    wide_at(&mut guest, PICTURE, "y");
    assert_eq!(date(&mut guest, 0, PICTURE, TEXT, 8), 3);
    assert_eq!(string_at(&guest, TEXT), "24");
    wide_at(&mut guest, PICTURE, "yyy");
    assert_eq!(date(&mut guest, 0, PICTURE, TEXT, 8), 5);
    assert_eq!(string_at(&guest, TEXT), "2024");
    wide_at(&mut guest, PICTURE, "yyyyy");
    assert_eq!(date(&mut guest, 0, PICTURE, TEXT, 8), 5);
    assert_eq!(string_at(&guest, TEXT), "2024");
}

#[test]
fn date_flags_calendars_and_capacities_are_refused_explicitly() {
    let mut guest = Guest::new(IMPORTS, &[]);
    system_time(&mut guest, [2024, 2, 4, 29, 13, 5, 7, 250]);

    // DATE_LONGDATE selects the en-US long date candidate.
    assert_eq!(date(&mut guest, DATE_LONGDATE, 0, TEXT, 64), 28);
    assert_eq!(string_at(&guest, TEXT), "Thursday, February 29, 2024");

    // Contradictory selectors and an unknown bit are ERROR_INVALID_FLAGS.
    assert_eq!(
        date(&mut guest, DATE_SHORTDATE | DATE_LONGDATE, 0, TEXT, 64),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_FLAGS);
    assert_eq!(
        date(&mut guest, DATE_AUTOLAYOUT | DATE_LTRREADING, 0, TEXT, 64),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_FLAGS);
    assert_eq!(date(&mut guest, 0x0000_0100, 0, TEXT, 64), 0);
    assert_eq!(guest.error(), ERROR_INVALID_FLAGS);

    // Alternate calendars and right-to-left reading have no modelled locale
    // data and fail explicitly.
    for flags in [DATE_USE_ALT_CALENDAR, DATE_RTLREADING] {
        assert_eq!(date(&mut guest, flags, 0, TEXT, 64), 0);
        assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    }

    // Year/month and month/day selectors are served from the catalogue.
    assert_eq!(date(&mut guest, DATE_YEARMONTH, 0, TEXT, 64), 14);
    assert_eq!(string_at(&guest, TEXT), "February 2024");
    assert_eq!(date(&mut guest, DATE_MONTHDAY, 0, TEXT, 64), 12);
    assert_eq!(string_at(&guest, TEXT), "February 29");

    // The era picture uses the catalogue's era name.
    wide_at(&mut guest, PICTURE, "gg yyyy");
    assert_eq!(date(&mut guest, 0, PICTURE, TEXT, 64), 10);
    assert_eq!(string_at(&guest, TEXT), "A.D. 2024");

    // The reserved calendar argument is documented as "must set to NULL".
    wide_at(&mut guest, CALENDAR, "gregorian");
    assert_eq!(
        guest.call("GetDateFormatEx", &[LOCALE, 0, TIME, 0, TEXT, 64, CALENDAR],),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    // A negative `int cchDate` is not a buffer size.
    assert_eq!(date(&mut guest, 0, 0, TEXT, 0xFFFF_FFFF), 0);
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    // A null buffer with a nonzero capacity is the documented insufficient
    // buffer failure, while a zero capacity is a length query.
    assert_eq!(date(&mut guest, 0, 0, 0, 64), 0);
    assert_eq!(guest.error(), ERROR_INSUFFICIENT_BUFFER);
    assert_eq!(date(&mut guest, 0, 0, 0, 0), 10);

    // An unsupported locale and an out-of-range date fail explicitly.
    wide_at(&mut guest, LOCALE, "zz-ZZ");
    assert_eq!(date(&mut guest, 0, 0, TEXT, 64), 0);
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    wide_at(&mut guest, LOCALE, "en-US");

    for fields in [
        [2023, 2, 4, 29, 13, 5, 7, 250],
        [1600, 1, 1, 1, 13, 5, 7, 250],
        [2024, 13, 4, 1, 13, 5, 7, 250],
        [2024, 1, 4, 0, 13, 5, 7, 250],
    ] {
        system_time(&mut guest, fields);
        assert_eq!(date(&mut guest, 0, 0, TEXT, 64), 0);
        assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    }
}

#[test]
fn null_date_uses_the_injected_guest_clock() {
    let state = ServicesState::new(Arc::new(MockClock::new(FILETIME_2024_02_29_130405)));
    let mut guest = Guest::with_state(IMPORTS, &[], state);
    wide_at(&mut guest, LOCALE, "en-US");

    assert_eq!(date_at(&mut guest, 0, 0, 0, TEXT, 64), 10);
    assert_eq!(string_at(&guest, TEXT), "2/29/2024");

    wide_at(&mut guest, PICTURE, "yyyy-MM-dd");
    assert_eq!(date_at(&mut guest, 0, 0, PICTURE, TEXT, 64), 11);
    assert_eq!(string_at(&guest, TEXT), "2024-02-29");

    wide_at(&mut guest, PICTURE, "HH:mm:ss");
    assert_eq!(time_at(&mut guest, 0, 0, PICTURE, TEXT, 64), 9);
    assert_eq!(string_at(&guest, TEXT), "13:04:05");
}

#[test]
fn time_minutes_and_null_time_follow_the_documented_rules() {
    let mut guest = Guest::new(IMPORTS, &[]);
    system_time(&mut guest, [2024, 2, 4, 29, 13, 4, 5, 250]);
    wide_at(&mut guest, LOCALE, "en-US");

    assert_eq!(time(&mut guest, TIME_NOMINUTESORSECONDS, 0, TEXT, 16), 5);
    assert_eq!(string_at(&guest, TEXT), "1 PM");

    assert_eq!(
        time(
            &mut guest,
            TIME_NOMINUTESORSECONDS | TIME_NOTIMEMARKER,
            0,
            TEXT,
            16
        ),
        2
    );
    assert_eq!(string_at(&guest, TEXT), "1");

    assert_eq!(
        time(
            &mut guest,
            TIME_NOMINUTESORSECONDS | TIME_FORCE24HOURFORMAT,
            0,
            TEXT,
            16
        ),
        3
    );
    assert_eq!(string_at(&guest, TEXT), "13");

    assert_eq!(
        time(&mut guest, TIME_NOSECONDS | TIME_NOTIMEMARKER, 0, TEXT, 16),
        5
    );
    assert_eq!(string_at(&guest, TEXT), "1:04");

    // More than two time pictures default to two.
    wide_at(&mut guest, PICTURE, "HHH:mm");
    assert_eq!(time(&mut guest, 0, PICTURE, TEXT, 16), 6);
    assert_eq!(string_at(&guest, TEXT), "13:04");

    // An unknown flag is ERROR_INVALID_FLAGS, and an out-of-range minute is
    // ERROR_INVALID_PARAMETER.
    assert_eq!(time(&mut guest, 0x0000_0100, 0, TEXT, 16), 0);
    assert_eq!(guest.error(), ERROR_INVALID_FLAGS);
    assert_eq!(time(&mut guest, 0, 0, 0, 16), 0);
    assert_eq!(guest.error(), ERROR_INSUFFICIENT_BUFFER);

    system_time(&mut guest, [2024, 2, 4, 29, 13, 60, 5, 250]);
    assert_eq!(time(&mut guest, 0, 0, TEXT, 16), 0);
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
}

#[test]
fn time_honours_seconds_marker_and_24_hour_flags() {
    let mut guest = Guest::new(IMPORTS, &[]);
    wide_at(&mut guest, LOCALE, "en-US");
    system_time(&mut guest, [2024, 2, 4, 29, 13, 5, 7, 250]);

    assert_eq!(time(&mut guest, 0, 0, TEXT, 16), 11);
    assert_eq!(string_at(&guest, TEXT), "1:05:07 PM");

    assert_eq!(time(&mut guest, TIME_NOSECONDS, 0, TEXT, 16), 8);
    assert_eq!(string_at(&guest, TEXT), "1:05 PM");

    assert_eq!(
        time(
            &mut guest,
            TIME_FORCE24HOURFORMAT | TIME_NOSECONDS,
            0,
            TEXT,
            16
        ),
        6
    );
    assert_eq!(string_at(&guest, TEXT), "13:05");

    assert_eq!(
        time(
            &mut guest,
            TIME_FORCE24HOURFORMAT | TIME_NOTIMEMARKER | TIME_NOSECONDS,
            0,
            TEXT,
            16
        ),
        6
    );
    assert_eq!(string_at(&guest, TEXT), "13:05");

    // Midnight is "12" in 12-hour form and "00" in 24-hour form.
    system_time(&mut guest, [2024, 2, 4, 29, 0, 5, 7, 250]);
    assert_eq!(time(&mut guest, 0, 0, TEXT, 16), 12);
    assert_eq!(string_at(&guest, TEXT), "12:05:07 AM");
    assert_eq!(time(&mut guest, TIME_FORCE24HOURFORMAT, 0, TEXT, 16), 9);
    assert_eq!(string_at(&guest, TEXT), "00:05:07");

    system_time(&mut guest, [2024, 2, 4, 29, 24, 5, 7, 250]);
    assert_eq!(time(&mut guest, 0, 0, TEXT, 16), 0);
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
}
