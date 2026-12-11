// SPDX-License-Identifier: GPL-3.0-or-later

//! Timezone, locale, collation, geolocation, code-page, normalization and IDN
//! services through the guest import table.
//!
//! Expected values come from the public structures (`TIME_ZONE_INFORMATION`,
//! `NUMBERFMTW`, `CURRENCYFMTW`), the documented DST rules and CLDR locale
//! data, not from the handlers. The catalogue is representative, so the tests
//! name the locales and zones `docs/runtime/nls-timezone.md` records.

mod support;

use support::{Guest, SCRATCH, routine};

const KERNEL32: &str = "kernel32.dll";
const TIMEZONE: &str = "api-ms-win-core-timezone-l1-1-0.dll";
const NORMALIZ: &str = "normaliz.dll";

const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "GetLastError"),
    (KERNEL32, "FileTimeToSystemTime"),
    (KERNEL32, "SystemTimeToFileTime"),
    (TIMEZONE, "GetTimeZoneInformation"),
    (TIMEZONE, "SetTimeZoneInformation"),
    (TIMEZONE, "GetDynamicTimeZoneInformation"),
    (TIMEZONE, "EnumDynamicTimeZoneInformation"),
    (TIMEZONE, "GetDynamicTimeZoneInformationEffectiveYears"),
    (TIMEZONE, "SetDynamicTimeZoneInformation"),
    (TIMEZONE, "GetTimeZoneInformationForYear"),
    (TIMEZONE, "SystemTimeToTzSpecificLocalTime"),
    (TIMEZONE, "TzSpecificLocalTimeToSystemTime"),
    (TIMEZONE, "SystemTimeToTzSpecificLocalTimeEx"),
    (TIMEZONE, "TzSpecificLocalTimeToSystemTimeEx"),
    (KERNEL32, "FileTimeToLocalFileTime"),
    (KERNEL32, "LocalFileTimeToFileTime"),
    (KERNEL32, "GetDateFormatA"),
    (KERNEL32, "GetDateFormatW"),
    (KERNEL32, "GetDateFormatEx"),
    (KERNEL32, "GetTimeFormatA"),
    (KERNEL32, "GetTimeFormatW"),
    (KERNEL32, "GetTimeFormatEx"),
    (KERNEL32, "GetDurationFormatEx"),
    (KERNEL32, "GetNumberFormatA"),
    (KERNEL32, "GetNumberFormatW"),
    (KERNEL32, "GetNumberFormatEx"),
    (KERNEL32, "GetCurrencyFormatA"),
    (KERNEL32, "GetCurrencyFormatW"),
    (KERNEL32, "GetCurrencyFormatEx"),
    (KERNEL32, "GetCalendarInfoEx"),
    (KERNEL32, "GetLocaleInfoW"),
    (KERNEL32, "GetLocaleInfoEx"),
    (KERNEL32, "GetSystemDefaultLocaleName"),
    (KERNEL32, "GetSystemDefaultLangID"),
    (KERNEL32, "GetUserDefaultUILanguage"),
    (KERNEL32, "GetSystemDefaultUILanguage"),
    (KERNEL32, "IsValidLocale"),
    (KERNEL32, "IsValidLocaleName"),
    (KERNEL32, "LCIDToLocaleName"),
    (KERNEL32, "ResolveLocaleName"),
    (KERNEL32, "CompareStringEx"),
    (KERNEL32, "CompareStringOrdinal"),
    (KERNEL32, "CompareStringA"),
    (KERNEL32, "FindNLSStringEx"),
    (KERNEL32, "LCMapStringEx"),
    (KERNEL32, "LCMapStringA"),
    (KERNEL32, "GetStringTypeExW"),
    (KERNEL32, "GetStringTypeExA"),
    (KERNEL32, "FoldStringA"),
    (KERNEL32, "FoldStringW"),
    (KERNEL32, "GetGeoInfoW"),
    (KERNEL32, "GetGeoInfoEx"),
    (KERNEL32, "GetUserGeoID"),
    (KERNEL32, "SetUserGeoID"),
    (KERNEL32, "GetCPInfo"),
    (KERNEL32, "GetCPInfoExW"),
    (KERNEL32, "EnumSystemLocalesW"),
    (KERNEL32, "EnumSystemLocalesEx"),
    (KERNEL32, "EnumDateFormatsExEx"),
    (KERNEL32, "EnumTimeFormatsEx"),
    (KERNEL32, "EnumCalendarInfoExEx"),
    (KERNEL32, "EnumSystemGeoID"),
    (KERNEL32, "EnumSystemCodePagesW"),
    (NORMALIZ, "NormalizeString"),
    (NORMALIZ, "IsNormalizedString"),
    (NORMALIZ, "IdnToAscii"),
    (NORMALIZ, "IdnToUnicode"),
    (NORMALIZ, "IdnToNameprepUnicode"),
];

const TIME: u64 = SCRATCH + 0x100;
const TEXT: u64 = SCRATCH + 0x200;
const TEXT2: u64 = SCRATCH + 0x400;
const PICTURE: u64 = SCRATCH + 0x500;
const LOCALE: u64 = SCRATCH + 0x600;
const TZ: u64 = SCRATCH + 0x700;
const TZ_OUT: u64 = SCRATCH + 0xB00;
const ST: u64 = SCRATCH + 0x900;
const ST2: u64 = SCRATCH + 0x920;
const FT: u64 = SCRATCH + 0x940;
const FT2: u64 = SCRATCH + 0x950;
const NUMBER_FMT: u64 = SCRATCH + 0x980;
const CURRENCY_FMT: u64 = SCRATCH + 0xA00;
const CP: u64 = SCRATCH + 0xA40;
const MARKER: u64 = SCRATCH + 0xFF0;

const ERROR_INVALID_PARAMETER: u64 = 87;
const ERROR_INSUFFICIENT_BUFFER: u64 = 122;
const ERROR_NO_MORE_ITEMS: u64 = 259;
const ERROR_INVALID_NAME: u64 = 123;
const ERROR_INVALID_FLAGS: u64 = 1004;

const LOCALE_RETURN_NUMBER: u64 = 0x2000_0000;
const LOCALE_NOUSEROVERRIDE: u64 = 0x8000_0000;
const LOCALE_ILZERO: u64 = 0x0000_0012;
const LOCALE_IDIGITS: u64 = 0x0000_0011;
const LOCALE_SDECIMAL: u64 = 0x0000_000E;
const CAL_SMONTHNAME1: u64 = 0x0000_0015;

const CSTR_LESS_THAN: u64 = 1;
const CSTR_EQUAL: u64 = 2;

const NORM_IGNORECASE: u64 = 0x0000_0001;
const FIND_FROMSTART: u64 = 0x0040_0000;
const LCMAP_UPPERCASE: u64 = 0x0000_0200;
const MAP_FOLDCZONE: u64 = 0x0000_0010;
const CT_CTYPE1: u64 = 0x0000_0001;
const NORMALIZATION_C: i64 = 1;
const NORMALIZATION_D: i64 = 2;

fn wide_at(guest: &mut Guest, address: u64, text: &str) {
    let bytes: Vec<u8> = text
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    guest.memory.write_bytes(address, &bytes).unwrap();
}

fn narrow_at(guest: &Guest, address: u64) -> String {
    let bytes: Vec<u8> = (0..256)
        .map(|index| guest.memory.read_u8(address + index).unwrap())
        .take_while(|byte| *byte != 0)
        .collect();
    String::from_utf8(bytes).unwrap()
}

fn string_at(guest: &Guest, address: u64) -> String {
    let units: Vec<u16> = (0..256)
        .map(|index| guest.u16_at(address + index * 2))
        .take_while(|unit| *unit != 0)
        .collect();
    String::from_utf16(&units).unwrap()
}

fn system_time(guest: &mut Guest, address: u64, fields: [u16; 8]) {
    for (index, field) in fields.into_iter().enumerate() {
        guest
            .memory
            .write_u16(address + index as u64 * 2, field)
            .unwrap();
    }
}

fn read_system_time(guest: &Guest, address: u64) -> [u16; 8] {
    let mut fields = [0u16; 8];
    for (index, field) in fields.iter_mut().enumerate() {
        *field = guest.u16_at(address + index as u64 * 2);
    }
    fields
}

fn write_name(guest: &mut Guest, address: u64, text: &str, units: usize) {
    for index in 0..units {
        let unit = text.encode_utf16().nth(index).unwrap_or(0);
        guest
            .memory
            .write_u16(address + index as u64 * 2, unit)
            .unwrap();
    }
}

#[allow(clippy::too_many_arguments)]
fn time_zone(
    guest: &mut Guest,
    address: u64,
    bias: i32,
    standard_name: &str,
    standard_date: [u16; 8],
    standard_bias: i32,
    daylight_name: &str,
    daylight_date: [u16; 8],
    daylight_bias: i32,
) {
    guest.memory.write_bytes(address, &[0u8; 172]).unwrap();
    guest.memory.write_u32(address, bias as u32).unwrap();
    write_name(guest, address + 4, standard_name, 32);
    system_time(guest, address + 68, standard_date);
    guest
        .memory
        .write_u32(address + 84, standard_bias as u32)
        .unwrap();
    write_name(guest, address + 88, daylight_name, 32);
    system_time(guest, address + 152, daylight_date);
    guest
        .memory
        .write_u32(address + 168, daylight_bias as u32)
        .unwrap();
}

fn read_i32(guest: &Guest, address: u64) -> i32 {
    guest.memory.read_u32(address).unwrap() as i32
}

fn read_time_zone(guest: &Guest, address: u64) -> (i32, [u16; 8], i32, [u16; 8], i32) {
    (
        read_i32(guest, address),
        read_system_time(guest, address + 68),
        read_i32(guest, address + 84),
        read_system_time(guest, address + 152),
        read_i32(guest, address + 168),
    )
}

#[test]
fn timezone_transitions_and_session_zone() {
    let mut guest = Guest::new(IMPORTS, &[]);
    // The initial session is UTC and the documented UNKNOWN identity.
    assert_eq!(guest.call("GetTimeZoneInformation", &[TZ_OUT]), 0);
    assert_eq!(read_i32(&guest, TZ_OUT), 0);
    assert_eq!(string_at(&guest, TZ_OUT + 4), "Coordinated Universal Time");

    // Pacific Standard Time: UTC-8, DST UTC-7, second Sunday in March to
    // first Sunday in November at 02:00 local.
    time_zone(
        &mut guest,
        TZ,
        480,
        "Pacific Standard Time",
        [0, 11, 0, 1, 2, 0, 0, 0],
        0,
        "Pacific Daylight Time",
        [0, 3, 0, 2, 2, 0, 0, 0],
        -60,
    );
    assert_eq!(guest.call("SetTimeZoneInformation", &[TZ]), 1);
    let state = guest.call("GetTimeZoneInformation", &[TZ_OUT]);
    assert_eq!(state, 1, "the injected 1601 clock is in standard time");
    assert_eq!(read_i32(&guest, TZ_OUT), 480);
    assert_eq!(string_at(&guest, TZ_OUT + 4), "Pacific Standard Time");

    // GetTimeZoneInformationForYear takes a dynamic structure. The catalogue
    // entry names the documented United States rule, and the API returns the
    // recurring rule itself (wYear zero, wDay an occurrence).
    assert_eq!(
        guest.call("EnumDynamicTimeZoneInformation", &[1, TZ_OUT]),
        0
    );
    assert_eq!(
        guest.call("GetTimeZoneInformationForYear", &[2026, TZ_OUT, TZ]),
        1
    );
    let (_, standard, _, daylight, _) = read_time_zone(&guest, TZ);
    assert_eq!(standard[0], 0);
    assert_eq!((standard[1], standard[3]), (11, 1));
    assert_eq!(daylight[0], 0);
    assert_eq!((daylight[1], daylight[3]), (3, 2));

    // A UTC summer instant is seven hours behind; the winter instant is
    // eight. Round-trips return the original UTC fields.
    for (fields, expected_hour) in [
        ([2026, 7, 3, 1, 12, 0, 0, 0], 5),
        ([2026, 12, 2, 1, 12, 0, 0, 0], 4),
    ] {
        system_time(&mut guest, ST, fields);
        assert_eq!(
            guest.call("SystemTimeToTzSpecificLocalTime", &[TZ, ST, ST2]),
            1
        );
        assert_eq!(read_system_time(&guest, ST2)[4], expected_hour);
        assert_eq!(
            guest.call("TzSpecificLocalTimeToSystemTime", &[TZ, ST2, ST]),
            1
        );
        assert_eq!(read_system_time(&guest, ST), fields);
        assert_eq!(
            guest.call("SystemTimeToTzSpecificLocalTimeEx", &[0, ST, ST2]),
            1
        );
        assert_eq!(read_system_time(&guest, ST2)[4], expected_hour);
        assert_eq!(
            guest.call("TzSpecificLocalTimeToSystemTimeEx", &[0, ST2, ST]),
            1
        );
        assert_eq!(read_system_time(&guest, ST), fields);
    }

    // FileTimeToLocalFileTime and its inverse use the same active bias.
    system_time(&mut guest, ST, [2026, 7, 3, 1, 12, 0, 0, 0]);
    assert_eq!(guest.call("SystemTimeToFileTime", &[ST, FT]), 1);
    assert_eq!(guest.call("FileTimeToLocalFileTime", &[FT, FT2]), 1);
    assert_eq!(guest.call("FileTimeToSystemTime", &[FT2, ST2]), 1);
    assert_eq!(read_system_time(&guest, ST2)[4], 5);
    assert_eq!(guest.call("LocalFileTimeToFileTime", &[FT2, FT]), 1);
    assert_eq!(guest.call("FileTimeToSystemTime", &[FT, ST2]), 1);
    assert_eq!(read_system_time(&guest, ST2)[4], 12);

    // A timezone bias is a whole number of minutes, so the 100-nanosecond
    // remainder must survive both conversions.
    let raw = guest.memory.read_u64(FT).unwrap();
    guest.memory.write_u64(FT, raw + 1).unwrap();
    assert_eq!(guest.call("FileTimeToLocalFileTime", &[FT, FT2]), 1);
    assert_eq!(guest.call("LocalFileTimeToFileTime", &[FT2, FT]), 1);
    assert_eq!(guest.memory.read_u64(FT).unwrap(), raw + 1);

    // The dynamic structure carries the public key name and the disabled
    // flag. Setting it by key selects the same catalogue entry.
    time_zone(
        &mut guest,
        TZ,
        0,
        "Pacific Standard Time",
        [0, 11, 0, 1, 2, 0, 0, 0],
        0,
        "Pacific Daylight Time",
        [0, 3, 0, 2, 2, 0, 0, 0],
        -60,
    );
    guest.memory.write_bytes(TZ + 172, &[0u8; 260]).unwrap();
    write_name(&mut guest, TZ + 172, "Pacific Standard Time", 128);
    assert_eq!(guest.call("SetDynamicTimeZoneInformation", &[TZ]), 1);
    assert_eq!(guest.call("GetDynamicTimeZoneInformation", &[TZ_OUT]), 1);
    assert_eq!(string_at(&guest, TZ_OUT + 172), "Pacific Standard Time");

    // The catalogue enumeration is stable and stops after the fifth entry.
    assert_eq!(
        guest.call("GetTimeZoneInformationForYear", &[1600, TZ, TZ_OUT]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    assert_eq!(
        guest.call("GetTimeZoneInformationForYear", &[2026, 0, 0]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    // The dynamic structure names its zone by key: an unknown key is refused
    // and an empty key (or a null pointer) selects the session zone.
    guest.memory.write_bytes(TZ_OUT, &[0u8; 432]).unwrap();
    write_name(&mut guest, TZ_OUT + 172, "Nowhere Standard Time", 128);
    assert_eq!(
        guest.call("GetTimeZoneInformationForYear", &[2026, TZ_OUT, TZ]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    guest.memory.write_bytes(TZ_OUT, &[0u8; 432]).unwrap();
    assert_eq!(
        guest.call("GetTimeZoneInformationForYear", &[2026, TZ_OUT, TZ]),
        1
    );
    assert_eq!(read_system_time(&guest, TZ + 68)[1], 11);
}

#[test]
fn date_time_and_duration_pictures_in_every_form() {
    let mut guest = Guest::new(IMPORTS, &[]);
    wide_at(&mut guest, LOCALE, "en-US");
    wide_at(&mut guest, LOCALE + 0x20, "fr-FR");
    wide_at(&mut guest, LOCALE + 0x40, "ja-JP");
    wide_at(&mut guest, LOCALE + 0x60, "zz-ZZ");
    system_time(&mut guest, TIME, [2024, 2, 4, 29, 13, 4, 5, 0]);

    // Short date through every form: A, W and Ex.
    assert_eq!(
        guest.call("GetDateFormatA", &[0x0409, 0, TIME, 0, TEXT, 16]),
        10
    );
    assert_eq!(narrow_at(&guest, TEXT), "2/29/2024");
    assert_eq!(
        guest.call("GetDateFormatW", &[0x0409, 0, TIME, 0, TEXT, 16]),
        10
    );
    assert_eq!(string_at(&guest, TEXT), "2/29/2024");
    assert_eq!(
        guest.call("GetDateFormatEx", &[LOCALE, 0, TIME, 0, TEXT, 16, 0]),
        10
    );
    assert_eq!(string_at(&guest, TEXT), "2/29/2024");

    // French short and long dates follow the locale's documented pictures.
    assert_eq!(
        guest.call("GetDateFormatW", &[0x040C, 0, TIME, 0, TEXT, 24]),
        11
    );
    assert_eq!(string_at(&guest, TEXT), "29/02/2024");
    assert_eq!(
        guest.call("GetDateFormatEx", &[LOCALE + 0x20, 2, TIME, 0, TEXT, 40, 0]),
        22
    );
    assert_eq!(string_at(&guest, TEXT), "jeudi 29 février 2024");

    // Japanese short date and 24-hour time.
    assert_eq!(
        guest.call("GetDateFormatEx", &[LOCALE + 0x40, 0, TIME, 0, TEXT, 24, 0]),
        11
    );
    assert_eq!(string_at(&guest, TEXT), "2024/02/29");
    assert_eq!(
        guest.call("GetTimeFormatEx", &[LOCALE + 0x40, 0, TIME, 0, TEXT, 16]),
        9
    );
    assert_eq!(string_at(&guest, TEXT), "13:04:05");

    // en-US time through A, W and Ex, and the 12-hour marker.
    assert_eq!(
        guest.call("GetTimeFormatW", &[0x0409, 0, TIME, 0, TEXT, 16]),
        11
    );
    assert_eq!(string_at(&guest, TEXT), "1:04:05 PM");
    assert_eq!(
        guest.call("GetTimeFormatA", &[0x0409, 0, TIME, 0, TEXT, 16]),
        11
    );
    assert_eq!(narrow_at(&guest, TEXT), "1:04:05 PM");
    assert_eq!(
        guest.call("GetTimeFormatEx", &[LOCALE, 0, TIME, 0, TEXT, 16]),
        11
    );
    assert_eq!(string_at(&guest, TEXT), "1:04:05 PM");

    // A caller picture replaces the default fields; a quoted literal is
    // copied and a doubled quote is one apostrophe.
    wide_at(&mut guest, PICTURE, "dddd 'on' yyyy/MM/dd");
    assert_eq!(
        guest.call("GetDateFormatEx", &[LOCALE, 0, TIME, PICTURE, TEXT, 32, 0]),
        23
    );
    assert_eq!(string_at(&guest, TEXT), "Thursday on 2024/02/29");

    // Durations count 100-nanosecond ticks and render the documented fields.
    wide_at(&mut guest, PICTURE, "hh:mm:ss");
    let ticks = (3600 + 2 * 60 + 3) * 10_000_000;
    assert_eq!(
        guest.call(
            "GetDurationFormatEx",
            &[LOCALE, 0, 0, ticks, PICTURE, TEXT, 16],
        ),
        9
    );
    assert_eq!(string_at(&guest, TEXT), "01:02:03");

    // Size queries and short buffers keep the documented failure shape.
    assert_eq!(
        guest.call("GetDateFormatEx", &[LOCALE, 0, TIME, 0, TEXT, 0, 0]),
        10
    );
    assert_eq!(
        guest.call("GetDateFormatEx", &[LOCALE, 0, TIME, 0, TEXT, 9, 0]),
        0
    );
    assert_eq!(guest.error(), ERROR_INSUFFICIENT_BUFFER);
    assert_eq!(
        guest.call("GetDateFormatEx", &[LOCALE + 0x60, 0, TIME, 0, TEXT, 16, 0]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
}

#[test]
fn number_currency_and_locale_information() {
    let mut guest = Guest::new(IMPORTS, &[]);
    wide_at(&mut guest, LOCALE, "de-DE");
    wide_at(&mut guest, LOCALE + 0x20, "fr-FR");
    wide_at(&mut guest, TEXT2, "1234567.891");

    // German separators and the two default fraction digits.
    assert_eq!(
        guest.call("GetNumberFormatEx", &[LOCALE, 0, TEXT2, 0, TEXT, 32]),
        13
    );
    assert_eq!(string_at(&guest, TEXT), "1.234.567,89");

    // A custom NUMBERFMTW with grouping 3;2;0 encodes 32: three digits in the
    // least-significant group, then groups of two.
    wide_at(&mut guest, TEXT2, "123456789");
    wide_at(&mut guest, PICTURE, ".");
    wide_at(&mut guest, PICTURE + 0x20, ",");
    guest.memory.write_bytes(NUMBER_FMT, &[0u8; 40]).unwrap();
    guest.memory.write_u32(NUMBER_FMT, 2).unwrap();
    guest.memory.write_u32(NUMBER_FMT + 4, 1).unwrap();
    guest.memory.write_u32(NUMBER_FMT + 8, 32).unwrap();
    guest.memory.write_u64(NUMBER_FMT + 16, PICTURE).unwrap();
    guest
        .memory
        .write_u64(NUMBER_FMT + 24, PICTURE + 0x20)
        .unwrap();
    guest.memory.write_u32(NUMBER_FMT + 32, 1).unwrap();
    assert_eq!(
        guest.call(
            "GetNumberFormatW",
            &[0x0409, 0, TEXT2, NUMBER_FMT, TEXT, 32]
        ),
        16
    );
    assert_eq!(string_at(&guest, TEXT), "12,34,56,789.00");

    // The input grammar is locale-independent: only '-', digits and one '.'
    // participate, so a comma is an invalid number even in German.
    wide_at(&mut guest, TEXT2, "1234567,891");
    assert_eq!(
        guest.call("GetNumberFormatEx", &[LOCALE, 0, TEXT2, 0, TEXT, 32]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    // A non-null custom format must carry its separators.
    guest.memory.write_bytes(NUMBER_FMT, &[0u8; 40]).unwrap();
    assert_eq!(
        guest.call(
            "GetNumberFormatW",
            &[0x0409, 0, TEXT2, NUMBER_FMT, TEXT, 32]
        ),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    // LOCALE_NOUSEROVERRIDE is valid only without a custom format.
    wide_at(&mut guest, TEXT2, "12");
    assert_eq!(
        guest.call(
            "GetNumberFormatW",
            &[0x0409, LOCALE_NOUSEROVERRIDE, TEXT2, NUMBER_FMT, TEXT, 32]
        ),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_FLAGS);

    // Every documented currency negative order.
    let expected = [
        "($1.50)", "-$1.50", "$-1.50", "$1.50-", "(1.50$)", "-1.50$", "1.50-$", "1.50$-",
        "-1.50 $", "-$ 1.50", "1.50 $-", "$ 1.50-", "$ -1.50", "1.50- $", "($ 1.50)", "(1.50 $)",
    ];
    wide_at(&mut guest, TEXT2, "-1.5");
    wide_at(&mut guest, PICTURE, ".");
    wide_at(&mut guest, PICTURE + 0x20, ",");
    wide_at(&mut guest, PICTURE + 0x40, "$");
    guest.memory.write_bytes(CURRENCY_FMT, &[0u8; 56]).unwrap();
    guest.memory.write_u32(CURRENCY_FMT, 2).unwrap();
    guest.memory.write_u32(CURRENCY_FMT + 4, 1).unwrap();
    guest.memory.write_u32(CURRENCY_FMT + 8, 3).unwrap();
    guest.memory.write_u64(CURRENCY_FMT + 16, PICTURE).unwrap();
    guest
        .memory
        .write_u64(CURRENCY_FMT + 24, PICTURE + 0x20)
        .unwrap();
    guest
        .memory
        .write_u64(CURRENCY_FMT + 40, PICTURE + 0x40)
        .unwrap();
    for (order, expected) in expected.iter().enumerate() {
        guest
            .memory
            .write_u32(CURRENCY_FMT + 32, order as u32)
            .unwrap();
        guest.memory.write_u32(CURRENCY_FMT + 36, 0).unwrap();
        assert_eq!(
            guest.call(
                "GetCurrencyFormatW",
                &[0x0409, 0, TEXT2, CURRENCY_FMT, TEXT, 32]
            ),
            (expected.len() + 1) as u64
        );
        assert_eq!(string_at(&guest, TEXT), *expected, "negative order {order}");
    }

    // The Ex form uses the French currency placement.
    wide_at(&mut guest, TEXT2, "1234.5");
    assert_eq!(
        guest.call(
            "GetCurrencyFormatEx",
            &[LOCALE + 0x20, 0, TEXT2, 0, TEXT, 32]
        ),
        11
    );
    assert_eq!(string_at(&guest, TEXT), "1\u{202f}234,50 €");

    // Locale information: strings and LOCALE_RETURN_NUMBER through the Ex
    // form, plus the legacy LCID form for a modelled culture.
    assert_eq!(
        guest.call(
            "GetLocaleInfoEx",
            &[LOCALE + 0x20, LOCALE_SDECIMAL, TEXT, 8]
        ),
        2
    );
    assert_eq!(string_at(&guest, TEXT), ",");
    assert_eq!(
        guest.call(
            "GetLocaleInfoEx",
            &[LOCALE + 0x20, LOCALE_SDECIMAL, TEXT, 0xFFFF_FFFF]
        ),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    assert_eq!(
        guest.call(
            "GetLocaleInfoEx",
            &[
                LOCALE + 0x20,
                LOCALE_RETURN_NUMBER | LOCALE_IDIGITS,
                TEXT,
                8
            ]
        ),
        2
    );
    assert_eq!(guest.memory.read_u32(TEXT).unwrap(), 2);
    assert_eq!(
        guest.call(
            "GetLocaleInfoEx",
            &[LOCALE + 0x20, LOCALE_RETURN_NUMBER | LOCALE_ILZERO, TEXT, 2],
        ),
        2
    );
    assert_eq!(guest.memory.read_u32(TEXT).unwrap(), 1);
    assert_eq!(
        guest.call("GetLocaleInfoW", &[0x040C, LOCALE_SDECIMAL, TEXT, 8]),
        2
    );
    assert_eq!(string_at(&guest, TEXT), ",");
    assert_eq!(
        guest.call(
            "GetLocaleInfoEx",
            &[
                LOCALE + 0x20,
                LOCALE_SDECIMAL | LOCALE_RETURN_NUMBER,
                TEXT,
                8
            ],
        ),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    // Calendar information uses the same locale table.
    assert_eq!(
        guest.call(
            "GetCalendarInfoEx",
            &[LOCALE + 0x20, 1, 0, CAL_SMONTHNAME1, TEXT, 16, ST]
        ),
        8
    );
    assert_eq!(string_at(&guest, TEXT), "janvier");
    // The numeric calendar type fills both the data and the value pointer.
    guest.memory.write_u32(ST, 0).unwrap();
    assert_eq!(
        guest.call(
            "GetCalendarInfoEx",
            &[
                LOCALE + 0x20,
                1,
                0,
                0x0000_0030 | LOCALE_RETURN_NUMBER,
                TEXT,
                2,
                ST
            ]
        ),
        2
    );
    assert_eq!(guest.memory.read_u32(ST).unwrap(), 2029);
}

#[test]
fn locale_identity_and_information() {
    let mut guest = Guest::new(IMPORTS, &[]);
    wide_at(&mut guest, LOCALE, "fr-FR");
    wide_at(&mut guest, LOCALE + 0x20, "fr");
    wide_at(&mut guest, LOCALE + 0x40, "en-US");

    assert_eq!(guest.call("GetSystemDefaultLocaleName", &[TEXT, 16]), 6);
    assert_eq!(string_at(&guest, TEXT), "en-US");
    assert_eq!(guest.call("GetSystemDefaultLangID", &[]), 0x0409);
    assert_eq!(guest.call("GetUserDefaultUILanguage", &[]), 0x0409);
    assert_eq!(guest.call("GetSystemDefaultUILanguage", &[]), 0x0409);
    assert_eq!(guest.call("IsValidLocaleName", &[LOCALE]), 1);
    wide_at(&mut guest, LOCALE + 0x60, "xx-XX");
    assert_eq!(guest.call("IsValidLocaleName", &[LOCALE + 0x60]), 0);
    assert_eq!(guest.call("IsValidLocale", &[0x040C, 1]), 1);
    assert_eq!(guest.call("IsValidLocale", &[0x040C, 0]), 0);
    assert_eq!(guest.error(), 1004);
    assert_eq!(guest.call("LCIDToLocaleName", &[0x040C, TEXT, 16, 0]), 6);
    assert_eq!(string_at(&guest, TEXT), "fr-FR");
    assert_eq!(guest.call("LCIDToLocaleName", &[0x7FFF, TEXT, 16, 0]), 0);
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    // ResolveLocaleName maps the language-only tag to the modelled culture.
    assert_eq!(
        guest.call("ResolveLocaleName", &[LOCALE + 0x20, TEXT, 16]),
        6
    );
    assert_eq!(string_at(&guest, TEXT), "fr-FR");
}

#[test]
fn compare_search_and_mapping() {
    let mut guest = Guest::new(IMPORTS, &[]);
    wide_at(&mut guest, LOCALE, "fr-FR");
    wide_at(&mut guest, TEXT, "École");
    wide_at(&mut guest, TEXT2, "école");

    assert_eq!(
        guest.call(
            "CompareStringEx",
            &[
                LOCALE,
                NORM_IGNORECASE,
                TEXT,
                u64::MAX,
                TEXT2,
                u64::MAX,
                0,
                0,
                0
            ]
        ),
        CSTR_EQUAL
    );
    assert_eq!(
        guest.call(
            "CompareStringEx",
            &[LOCALE, 0, TEXT, u64::MAX, TEXT2, u64::MAX, 0, 0, 0]
        ),
        CSTR_LESS_THAN
    );
    assert_eq!(
        guest.call(
            "CompareStringOrdinal",
            &[TEXT, u64::MAX, TEXT2, u64::MAX, 1]
        ),
        CSTR_EQUAL
    );
    assert_eq!(
        guest.call(
            "CompareStringOrdinal",
            &[TEXT, u64::MAX, TEXT2, u64::MAX, 0]
        ),
        CSTR_LESS_THAN
    );

    wide_at(&mut guest, TEXT, "hello world");
    wide_at(&mut guest, TEXT2, "world");
    guest.memory.write_u32(ST, 0).unwrap();
    assert_eq!(
        guest.call(
            "FindNLSStringEx",
            &[
                LOCALE + 0x20,
                FIND_FROMSTART,
                TEXT,
                u64::MAX,
                TEXT2,
                u64::MAX,
                ST,
                0,
                0
            ],
        ),
        6
    );
    assert_eq!(guest.memory.read_u32(ST).unwrap(), 5);
    assert_eq!(
        guest.call(
            "FindNLSStringEx",
            &[
                LOCALE + 0x20,
                FIND_FROMSTART,
                TEXT,
                u64::MAX,
                TEXT2,
                u64::MAX,
                0,
                0,
                0
            ],
        ),
        6
    );

    wide_at(&mut guest, TEXT, "école");
    // A -1 source count maps and counts the terminator.
    assert_eq!(
        guest.call(
            "LCMapStringEx",
            &[
                LOCALE + 0x20,
                LCMAP_UPPERCASE,
                TEXT,
                u64::MAX,
                TEXT2,
                16,
                0,
                0,
                0
            ],
        ),
        6
    );
    assert_eq!(string_at(&guest, TEXT2), "ÉCOLE");

    // LCMapStringEx's final argument is a reserved sort handle.
    assert_eq!(
        guest.call(
            "LCMapStringEx",
            &[
                LOCALE + 0x20,
                LCMAP_UPPERCASE,
                TEXT,
                u64::MAX,
                TEXT2,
                16,
                0,
                0,
                1
            ],
        ),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    wide_at(&mut guest, TEXT, "ＡＢ");
    assert_eq!(
        guest.call("FoldStringW", &[MAP_FOLDCZONE, TEXT, u64::MAX, TEXT2, 16]),
        3
    );
    assert_eq!(string_at(&guest, TEXT2), "AB");

    wide_at(&mut guest, TEXT, "A1 ");
    assert_eq!(
        guest.call("GetStringTypeExW", &[0x0409, CT_CTYPE1, TEXT, 3, TEXT2]),
        1
    );
    assert_eq!(guest.u16_at(TEXT2), 0x0181);
    assert_eq!(guest.u16_at(TEXT2 + 2), 0x0084);
    assert_eq!(guest.u16_at(TEXT2 + 4), 0x0048);
}

#[test]
fn counted_narrow_strings_and_mapping_flags() {
    let mut guest = Guest::new(IMPORTS, &[]);
    wide_at(&mut guest, LOCALE, "en-US");
    guest.memory.write_bytes(TEXT, b"abcdef\0").unwrap();

    // GetStringTypeExA reads exactly cchSrc bytes: two classes, no overrun.
    guest.memory.write_u16(TEXT2, 0xAAAA).unwrap();
    guest.memory.write_u16(TEXT2 + 4, 0xAAAA).unwrap();
    assert_eq!(
        guest.call("GetStringTypeExA", &[0x0409, CT_CTYPE1, TEXT, 2, TEXT2]),
        1
    );
    assert_eq!(guest.u16_at(TEXT2), 0x0182);
    assert_eq!(guest.u16_at(TEXT2 + 2), 0x0182);
    assert_eq!(guest.u16_at(TEXT2 + 4), 0xAAAA);
    // The bidirectional class table is refused, not answered with zeros.
    assert_eq!(
        guest.call("GetStringTypeExA", &[0x0409, 0x0002, TEXT, 2, TEXT2]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_FLAGS);
    // CT_CTYPE3 exposes the bounded vowel class.
    assert_eq!(
        guest.call("GetStringTypeExA", &[0x0409, 0x0004, TEXT, 1, TEXT2]),
        1
    );
    assert_eq!(guest.u16_at(TEXT2), 0x0004);

    // LCMapStringA likewise stops at the count, and -1 maps and counts NUL.
    assert_eq!(
        guest.call(
            "LCMapStringA",
            &[0x0409, LCMAP_UPPERCASE, TEXT, 2, TEXT2, 16]
        ),
        2
    );
    assert_eq!(guest.memory.read_u8(TEXT2).unwrap(), b'A');
    assert_eq!(guest.memory.read_u8(TEXT2 + 1).unwrap(), b'B');
    assert_eq!(guest.u16_at(TEXT2 + 4), 0xAAAA);
    assert_eq!(
        guest.call(
            "LCMapStringA",
            &[0x0409, LCMAP_UPPERCASE, TEXT, u64::MAX, TEXT2, 16]
        ),
        7
    );
    assert_eq!(narrow_at(&guest, TEXT2), "ABCDEF");
    assert_eq!(guest.memory.read_u8(TEXT2 + 6).unwrap(), 0);

    // FoldStringA honours the count too, and -1 folds and counts the NUL.
    guest.memory.write_u16(TEXT2 + 2, 0xAAAA).unwrap();
    assert_eq!(guest.call("FoldStringA", &[0x200, TEXT, 2, TEXT2, 16]), 2);
    assert_eq!(guest.memory.read_u8(TEXT2).unwrap(), b'A');
    assert_eq!(guest.memory.read_u8(TEXT2 + 1).unwrap(), b'B');
    assert_eq!(guest.u16_at(TEXT2 + 2), 0xAAAA);
    assert_eq!(
        guest.call("FoldStringA", &[0x200, TEXT, u64::MAX, TEXT2, 16]),
        7
    );
    assert_eq!(narrow_at(&guest, TEXT2), "ABCDEF");
    assert_eq!(guest.memory.read_u8(TEXT2 + 6).unwrap(), 0);

    // CT_CTYPE3 classifies a combining mark as nonspacing and diacritic.
    wide_at(&mut guest, TEXT, "\u{301}");
    assert_eq!(
        guest.call("GetStringTypeExW", &[0x0409, 0x0004, TEXT, 1, TEXT2]),
        1
    );
    assert_eq!(guest.u16_at(TEXT2), 0x0003);

    // A sort key is deterministic, forbids case flags and rejects undefined
    // bits instead of ignoring them.
    wide_at(&mut guest, TEXT, "abc");
    guest.memory.write_bytes(TEXT2, &[0xAA; 16]).unwrap();
    assert_eq!(
        guest.call(
            "LCMapStringEx",
            &[LOCALE, 0x400, TEXT, 3, TEXT2, 16, 0, 0, 0]
        ),
        10
    );
    assert_eq!(guest.memory.read_u8(TEXT2 + 9).unwrap(), 0);
    assert_eq!(guest.memory.read_u8(TEXT2 + 10).unwrap(), 0xAA);
    for flags in [0x400 | 0x8000, 0x400 | LCMAP_UPPERCASE] {
        assert_eq!(
            guest.call(
                "LCMapStringEx",
                &[LOCALE, flags, TEXT, 3, TEXT2, 16, 0, 0, 0]
            ),
            0
        );
        assert_eq!(guest.error(), ERROR_INVALID_FLAGS);
    }

    // A value longer than the source cannot match, in every search mode; the
    // engine must not read past the source.
    wide_at(&mut guest, TEXT, "ab");
    wide_at(&mut guest, TEXT2, "abc");
    for flags in [0, FIND_FROMSTART, 0x0010_0000, 0x0020_0000, 0x0080_0000] {
        assert_eq!(
            guest.call(
                "FindNLSStringEx",
                &[LOCALE, flags, TEXT, u64::MAX, TEXT2, u64::MAX, ST, 0, 0]
            ) as i32,
            -1
        );
    }
    assert_eq!(
        guest.call(
            "FindNLSStringEx",
            &[LOCALE, 0, 0, u64::MAX, TEXT2, u64::MAX, ST, 0, 0]
        ) as i32,
        -1
    );

    // With no case flag the mapping is the identity, and BYTEREV reverses the
    // output's byte order.
    wide_at(&mut guest, TEXT, "aBc");
    assert_eq!(
        guest.call(
            "LCMapStringEx",
            &[LOCALE, 0, TEXT, u64::MAX, TEXT2, 16, 0, 0, 0]
        ),
        4
    );
    assert_eq!(string_at(&guest, TEXT2), "aBc");
    wide_at(&mut guest, TEXT, "AB");
    assert_eq!(
        guest.call(
            "LCMapStringEx",
            &[LOCALE, 0x800, TEXT, 2, TEXT2, 16, 0, 0, 0]
        ),
        2
    );
    assert_eq!(guest.u16_at(TEXT2), 0x4200);
    assert_eq!(guest.u16_at(TEXT2 + 2), 0x4100);

    // FoldString folds fullwidth forms and ligatures only when asked.
    wide_at(&mut guest, TEXT, "ＡＢ");
    assert_eq!(
        guest.call("FoldStringW", &[0, TEXT, u64::MAX, TEXT2, 16]),
        3
    );
    assert_eq!(string_at(&guest, TEXT2), "ＡＢ");
    assert_eq!(
        guest.call("FoldStringW", &[MAP_FOLDCZONE, TEXT, u64::MAX, TEXT2, 16]),
        3
    );
    assert_eq!(string_at(&guest, TEXT2), "AB");
    wide_at(&mut guest, TEXT, "ﬁ");
    assert_eq!(
        guest.call("FoldStringW", &[0, TEXT, u64::MAX, TEXT2, 16]),
        2
    );
    assert_eq!(string_at(&guest, TEXT2), "ﬁ");
    assert_eq!(
        guest.call("FoldStringW", &[0x2000, TEXT, u64::MAX, TEXT2, 16]),
        3
    );
    assert_eq!(string_at(&guest, TEXT2), "fi");
}

#[test]
fn geo_and_codepage_information() {
    let mut guest = Guest::new(IMPORTS, &[]);
    wide_at(&mut guest, LOCALE, "FR");

    assert_eq!(guest.call("GetGeoInfoW", &[250, 4, TEXT, 8, 0]), 3);
    assert_eq!(string_at(&guest, TEXT), "FR");
    assert_eq!(guest.call("GetGeoInfoW", &[250, 8, TEXT, 16, 0]), 7);
    assert_eq!(string_at(&guest, TEXT), "France");
    assert_eq!(guest.call("GetGeoInfoEx", &[LOCALE, 8, TEXT, 16]), 7);
    assert_eq!(string_at(&guest, TEXT), "France");
    assert_eq!(guest.call("GetGeoInfoW", &[9999, 4, TEXT, 8, 0]), 0);
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    assert_eq!(guest.call("GetUserGeoID", &[16]), 244);
    assert_eq!(guest.call("SetUserGeoID", &[250]), 1);
    assert_eq!(guest.call("GetUserGeoID", &[16]), 250);
    assert_eq!(guest.call("SetUserGeoID", &[9999]), 0);
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    guest.memory.write_bytes(CP, &[0xAAu8; 576]).unwrap();
    assert_eq!(guest.call("GetCPInfoExW", &[1252, 0, CP]), 1);
    assert_eq!(guest.memory.read_u32(CP).unwrap(), 1);
    assert_eq!(guest.memory.read_u32(CP + 20).unwrap(), 1252);
    assert_eq!(string_at(&guest, CP + 24), "windows-1252");
    // The whole 544-byte structure is written, with the name array zeroed
    // after the name; the bytes beyond it are untouched.
    assert_eq!(guest.memory.read_u8(CP + 543).unwrap(), 0);
    assert_eq!(guest.memory.read_u8(CP + 544).unwrap(), 0xAA);
    assert_eq!(guest.call("GetCPInfoExW", &[1252, 1, CP]), 0);
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);

    guest.memory.write_bytes(CP, &[0u8; 18]).unwrap();
    assert_eq!(guest.call("GetCPInfo", &[1252, CP]), 1);
    assert_eq!(guest.memory.read_u32(CP).unwrap(), 1);
}

fn marker_routine() -> Vec<u8> {
    let mut code = vec![
        0xC6, 0x04, 0x25, 0xF0, 0x0F, 0x05, 0x00, 0x01, // mov byte ptr [0x50ff0], 1
        0xB8, 0x01, 0x00, 0x00, 0x00, // mov eax, 1
        0xC3,
    ];
    assert_eq!(code.len(), 14);
    code.shrink_to_fit();
    code
}

fn stop_routine() -> Vec<u8> {
    vec![
        0xC6, 0x04, 0x25, 0xF0, 0x0F, 0x05, 0x00, 0x01, // mov byte ptr [0x50ff0], 1
        0x31, 0xC0, // xor eax, eax
        0xC3,
    ]
}

/// Records the first callback argument (Win64 RCX) and stops the enumeration.
fn record_routine() -> Vec<u8> {
    let mut code = vec![
        0x48, 0x89, 0x0C, 0x25, 0xF0, 0x0F, 0x05, 0x00, // mov [0x50ff0], rcx
        0x31, 0xC0, // xor eax, eax
        0xC3,
    ];
    code.shrink_to_fit();
    code
}

#[test]
fn enumeration_callbacks_stop_on_false() {
    let routines = [marker_routine(), stop_routine(), record_routine()];
    let mut guest = Guest::new(IMPORTS, &routines);
    wide_at(&mut guest, LOCALE, "fr-FR");

    assert_eq!(
        guest.call("EnumSystemLocalesEx", &[routine(0), 0, 0x1234, 0]),
        1
    );
    assert_eq!(guest.memory.read_u8(MARKER).unwrap(), 1);
    guest.memory.write_u8(MARKER, 0).unwrap();
    assert_eq!(guest.call("EnumSystemLocalesW", &[routine(1), 1]), 0);
    assert_eq!(guest.memory.read_u8(MARKER).unwrap(), 1);

    // An Ex callback receives the locale and the formatted candidate.
    guest.memory.write_u8(MARKER, 0).unwrap();
    assert_eq!(
        guest.call("EnumDateFormatsExEx", &[routine(0), LOCALE, 1, 0]),
        1
    );
    assert_eq!(guest.memory.read_u8(MARKER).unwrap(), 1);
    assert_eq!(
        guest.call("EnumDateFormatsExEx", &[routine(1), LOCALE, 1, 0]),
        0
    );

    assert_eq!(
        guest.call("EnumTimeFormatsEx", &[routine(0), LOCALE, 0, 0]),
        1
    );
    assert_eq!(
        guest.call(
            "EnumCalendarInfoExEx",
            &[routine(0), LOCALE, 1, 0, CAL_SMONTHNAME1, 0],
        ),
        1
    );
    assert_eq!(guest.call("EnumSystemGeoID", &[16, 0, routine(0)]), 1);
    // The first GeoID delivered is the catalogue's first entry, 244.
    assert_eq!(guest.call("EnumSystemGeoID", &[16, 0, routine(2)]), 0);
    assert_eq!(guest.memory.read_u32(MARKER).unwrap(), 244);
    guest.memory.write_u8(MARKER, 0).unwrap();
    assert_eq!(guest.call("EnumSystemCodePagesW", &[routine(0), 1]), 1);
    assert_eq!(guest.memory.read_u8(MARKER).unwrap(), 1);
    assert_eq!(guest.call("EnumSystemCodePagesW", &[routine(1), 1]), 0);

    // A null callback and an unknown flag are refused before any enumeration.
    assert_eq!(guest.call("EnumSystemLocalesEx", &[0, 0, 0, 0]), 0);
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    assert_eq!(guest.call("EnumSystemLocalesEx", &[routine(0), 4, 0, 0]), 0);
    assert_eq!(guest.error(), 1004);
}

#[test]
fn normalization_and_idn() {
    let mut guest = Guest::new(IMPORTS, &[]);
    wide_at(&mut guest, TEXT, "é");
    wide_at(&mut guest, TEXT2, "e\u{301}");

    // NFD turns the precomposed letter into base plus combining acute; NFC
    // returns it. The all-forms argument -1 includes the terminator.
    assert_eq!(
        guest.call(
            "NormalizeString",
            &[NORMALIZATION_D as u64, TEXT, u64::MAX, TEXT2, 16],
        ),
        3
    );
    assert_eq!(guest.u16_at(TEXT2), u16::from(b'e'));
    assert_eq!(guest.u16_at(TEXT2 + 2), 0x0301);
    assert_eq!(
        guest.call(
            "NormalizeString",
            &[NORMALIZATION_C as u64, TEXT2, u64::MAX, TEXT, 16],
        ),
        2
    );
    assert_eq!(string_at(&guest, TEXT), "é");
    assert_eq!(
        guest.call(
            "IsNormalizedString",
            &[NORMALIZATION_C as u64, TEXT, u64::MAX]
        ),
        1
    );
    wide_at(&mut guest, TEXT, "é");
    assert_eq!(
        guest.call(
            "IsNormalizedString",
            &[NORMALIZATION_D as u64, TEXT, u64::MAX]
        ),
        0
    );

    // A size query returns the required count; a short destination is the
    // documented negative requirement.
    assert_eq!(
        guest.call(
            "NormalizeString",
            &[NORMALIZATION_D as u64, TEXT, u64::MAX, 0, 0],
        ),
        3
    );
    assert_eq!(
        guest.call(
            "NormalizeString",
            &[NORMALIZATION_D as u64, TEXT, u64::MAX, TEXT2, 2],
        ),
        0xFFFF_FFFD
    );
    assert_eq!(guest.error(), ERROR_INSUFFICIENT_BUFFER);

    // RFC 3492 vectors: bücher and 例え round-trip through the IDN labels.
    wide_at(&mut guest, TEXT, "bücher");
    assert_eq!(
        guest.call("IdnToAscii", &[0, TEXT, u64::MAX, TEXT2, 64]),
        14
    );
    assert_eq!(narrow_at(&guest, TEXT2), "xn--bcher-kva");
    wide_at(&mut guest, TEXT2, "xn--bcher-kva");
    assert_eq!(
        guest.call("IdnToUnicode", &[0, TEXT2, u64::MAX, TEXT, 64]),
        7
    );
    assert_eq!(string_at(&guest, TEXT), "bücher");

    wide_at(&mut guest, TEXT, "例え");
    assert_eq!(
        guest.call("IdnToAscii", &[0, TEXT, u64::MAX, TEXT2, 64]),
        12
    );
    assert_eq!(narrow_at(&guest, TEXT2), "xn--r8jz45g");
    wide_at(&mut guest, TEXT2, "xn--r8jz45g");
    assert_eq!(
        guest.call("IdnToUnicode", &[0, TEXT2, u64::MAX, TEXT, 64]),
        3
    );
    assert_eq!(string_at(&guest, TEXT), "例え");

    // Multi-label names keep their separators in both directions.
    wide_at(&mut guest, TEXT, "bücher.example");
    assert_eq!(
        guest.call("IdnToAscii", &[0, TEXT, u64::MAX, TEXT2, 64]),
        22
    );
    assert_eq!(narrow_at(&guest, TEXT2), "xn--bcher-kva.example");
    wide_at(&mut guest, TEXT2, "xn--bcher-kva.example");
    assert_eq!(
        guest.call("IdnToUnicode", &[0, TEXT2, u64::MAX, TEXT, 64]),
        15
    );
    assert_eq!(string_at(&guest, TEXT), "bücher.example");

    wide_at(&mut guest, TEXT, "BÜCHER.EXAMPLE");
    assert_eq!(
        guest.call("IdnToNameprepUnicode", &[0, TEXT, u64::MAX, TEXT2, 64]),
        15
    );
    assert_eq!(string_at(&guest, TEXT2), "bücher.example");

    // A short non-ASCII label must not panic while checking for `xn--`.
    wide_at(&mut guest, TEXT, "aéé");
    assert_ne!(guest.call("IdnToAscii", &[0, TEXT, u64::MAX, TEXT2, 64]), 0);

    // The email and raw-Punycode modes are not implemented, so they fail
    // explicitly instead of silently producing the ordinary result.
    wide_at(&mut guest, TEXT, "bücher");
    assert_eq!(
        guest.call("IdnToAscii", &[0x4, TEXT, u64::MAX, TEXT2, 64]),
        0
    );
    assert_eq!(guest.error(), 1004);
    assert_eq!(
        guest.call("IdnToUnicode", &[0x8, TEXT, u64::MAX, TEXT2, 64]),
        0
    );
    assert_eq!(guest.error(), 1004);

    // Control characters always fail, in both directions, and STD3 applies
    // to the ASCII labels of either conversion.
    wide_at(&mut guest, TEXT, "bad name");
    assert_eq!(guest.call("IdnToAscii", &[0, TEXT, u64::MAX, TEXT2, 64]), 0);
    assert_eq!(guest.error(), ERROR_INVALID_NAME);
    assert_eq!(
        guest.call("IdnToUnicode", &[0, TEXT, u64::MAX, TEXT2, 64]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_NAME);
    wide_at(&mut guest, TEXT, "a_b");
    assert_ne!(guest.call("IdnToAscii", &[0, TEXT, u64::MAX, TEXT2, 64]), 0);
    assert_eq!(
        guest.call("IdnToAscii", &[0x2, TEXT, u64::MAX, TEXT2, 64]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_NAME);
    assert_eq!(
        guest.call("IdnToUnicode", &[0x2, TEXT, u64::MAX, TEXT2, 64]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_NAME);
    assert_ne!(
        guest.call("IdnToUnicode", &[0, TEXT, u64::MAX, TEXT2, 64]),
        0
    );

    // A caller that counts the trailing NUL in the input length still gets a
    // converted, terminated result.
    wide_at(&mut guest, TEXT, "bücher");
    assert_eq!(guest.call("IdnToAscii", &[0, TEXT, 7, TEXT2, 64]), 14);
    assert_eq!(narrow_at(&guest, TEXT2), "xn--bcher-kva");
    wide_at(&mut guest, TEXT, "xn--bcher-kva");
    assert_eq!(guest.call("IdnToUnicode", &[0, TEXT, 14, TEXT2, 64]), 7);
    assert_eq!(string_at(&guest, TEXT2), "bücher");

    // DEL is refused even though it is outside the C0 range. The
    // allow-unassigned flag is accepted; without an assignment table it has
    // no observable effect.
    wide_at(&mut guest, TEXT, "a\u{7f}b");
    assert_eq!(guest.call("IdnToAscii", &[0, TEXT, u64::MAX, TEXT2, 64]), 0);
    assert_eq!(guest.error(), ERROR_INVALID_NAME);
    wide_at(&mut guest, TEXT, "bücher");
    assert_ne!(
        guest.call("IdnToAscii", &[0x1, TEXT, u64::MAX, TEXT2, 64]),
        0
    );

    // Malformed A-labels are refused with ERROR_INVALID_NAME.
    wide_at(&mut guest, TEXT, "xn--$$$");
    assert_eq!(
        guest.call("IdnToUnicode", &[0, TEXT, u64::MAX, TEXT2, 64]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_NAME);
    wide_at(&mut guest, TEXT, "xn--");
    assert_eq!(guest.call("IdnToAscii", &[0, TEXT, u64::MAX, TEXT2, 64]), 0);
    assert_eq!(guest.error(), ERROR_INVALID_NAME);

    // An unknown form and an unpaired surrogate are refused.
    wide_at(&mut guest, TEXT, "é");
    assert_eq!(
        guest.call("NormalizeString", &[3, TEXT, u64::MAX, TEXT2, 16]),
        0
    );
    assert_eq!(guest.error(), ERROR_INVALID_PARAMETER);
    guest.memory.write_u16(TEXT, 0xD800).unwrap();
    guest.memory.write_u16(TEXT + 2, 0).unwrap();
    assert_eq!(
        guest.call(
            "NormalizeString",
            &[NORMALIZATION_C as u64, TEXT, u64::MAX, TEXT2, 16]
        ),
        0
    );
    assert_eq!(guest.error(), 1113);
}

#[test]
fn timezone_enumeration_is_bounded() {
    let mut guest = Guest::new(IMPORTS, &[]);
    assert_eq!(
        guest.call("EnumDynamicTimeZoneInformation", &[0, TZ_OUT]),
        0
    );
    assert_eq!(
        guest.call("EnumDynamicTimeZoneInformation", &[5, TZ_OUT]),
        ERROR_NO_MORE_ITEMS
    );
    assert_eq!(
        guest.call(
            "GetDynamicTimeZoneInformationEffectiveYears",
            &[TZ_OUT, ST, ST2]
        ),
        0
    );
    assert_eq!(
        guest.call("GetTimeZoneInformationForYear", &[2026, 0, TZ_OUT]),
        1
    );
}
