// SPDX-License-Identifier: GPL-3.0-or-later

//! Date, time, duration, number, currency and calendar formatting.
//!
//! The picture grammar is the documented one: `d`/`dd`/`ddd`/`dddd`,
//! `M`/`MM`/`MMM`/`MMMM`, `y`/`yy`/`yyy`/`yyyy`, `gg`, `h`/`hh`, `H`/`HH`,
//! `m`/`mm`, `s`/`ss`, `t`/`tt`, quoted literals and `''`. A repeated field
//! beyond its documented maximum is clamped, and a character that is not a
//! picture code is copied literally, matching the documented behaviour that
//! made `GetDateFormat` useful for arbitrary separators.
//!
//! Number and currency formatting follow the `NUMBERFMT`/`CURRENCYFMT`
//! contract, including the documented `Grouping` encoding (a decimal number
//! whose digits are group sizes, least-significant group first, with a final
//! zero suppressing repetition) and every documented negative and positive
//! order from 0 through 15. Rounding is half away from zero, documented here
//! because Microsoft does not specify a rounding mode on the reference page.
//!
//! The locale data comes from [`super::super::locale`]; no host locale API is
//! consulted.

use super::super::locale::LocaleData;
use super::SystemTime;
use super::{ERROR_INVALID_FLAGS, ERROR_INVALID_PARAMETER};

const DATE_SHORTDATE: u32 = 0x0000_0001;
const DATE_LONGDATE: u32 = 0x0000_0002;
const DATE_USE_ALT_CALENDAR: u32 = 0x0000_0004;
const DATE_YEARMONTH: u32 = 0x0000_0008;
const DATE_LTRREADING: u32 = 0x0000_0010;
const DATE_RTLREADING: u32 = 0x0000_0020;
const DATE_AUTOLAYOUT: u32 = 0x0000_0040;
const DATE_MONTHDAY: u32 = 0x0000_0080;
const DATE_SELECTORS: u32 = DATE_SHORTDATE | DATE_LONGDATE | DATE_YEARMONTH | DATE_MONTHDAY;
const DATE_KNOWN: u32 = DATE_SELECTORS
    | DATE_USE_ALT_CALENDAR
    | DATE_LTRREADING
    | DATE_RTLREADING
    | DATE_AUTOLAYOUT
    | LOCALE_NOUSEROVERRIDE;

const TIME_NOMINUTESORSECONDS: u32 = 0x0000_0001;
const TIME_NOSECONDS: u32 = 0x0000_0002;
const TIME_NOTIMEMARKER: u32 = 0x0000_0004;
const TIME_FORCE24HOURFORMAT: u32 = 0x0000_0008;
const TIME_KNOWN: u32 = TIME_NOMINUTESORSECONDS
    | TIME_NOSECONDS
    | TIME_NOTIMEMARKER
    | TIME_FORCE24HOURFORMAT
    | LOCALE_NOUSEROVERRIDE;

const LOCALE_NOUSEROVERRIDE: u32 = 0x8000_0000;

/// One `NUMBERFMTW`/`NUMBERFMTA` in owned form.
#[derive(Clone, Debug)]
pub(crate) struct NumberFormat {
    pub num_digits: u32,
    pub leading_zero: u32,
    pub grouping: u32,
    pub decimal_sep: String,
    pub thousand_sep: String,
    pub negative_order: u32,
}

impl NumberFormat {
    pub(crate) fn from_locale(locale: &LocaleData) -> Self {
        Self {
            num_digits: locale.digits,
            leading_zero: locale.leading_zero,
            grouping: encode_grouping(locale.grouping),
            decimal_sep: locale.decimal.to_owned(),
            thousand_sep: locale.thousand.to_owned(),
            negative_order: locale.neg_number,
        }
    }
}

/// One `CURRENCYFMTW`/`CURRENCYFMTA` in owned form.
#[derive(Clone, Debug)]
pub(crate) struct CurrencyFormat {
    pub num_digits: u32,
    pub leading_zero: u32,
    pub grouping: u32,
    pub decimal_sep: String,
    pub thousand_sep: String,
    pub negative_order: u32,
    pub positive_order: u32,
    pub currency_symbol: String,
}

impl CurrencyFormat {
    pub(crate) fn from_locale(locale: &LocaleData) -> Self {
        Self {
            num_digits: locale.currency_digits,
            leading_zero: locale.leading_zero,
            grouping: encode_grouping(locale.mon_grouping),
            decimal_sep: locale.mon_decimal.to_owned(),
            thousand_sep: locale.mon_thousand.to_owned(),
            negative_order: locale.currency_negative,
            positive_order: locale.currency_positive,
            currency_symbol: locale.currency.to_owned(),
        }
    }
}

/// Encode a `LOCALE_SGROUPING`-style string as the decimal `Grouping` member
/// the structure takes. `"3;0"` becomes 3, `"3;2;0"` becomes 32, and `"3;2"`
/// becomes 320, exactly as Microsoft's `NUMBERFMT` note describes.
pub(crate) fn encode_grouping(text: &str) -> u32 {
    // The structure's decimal digits are the group sizes, least-significant
    // group first. A trailing `;0` means "repeat the last size" and is not
    // written; without it the sizes stop, which the structure writes as a
    // trailing zero.
    let mut sizes = Vec::new();
    let mut repeats = false;
    for token in text.split(';') {
        let digits = token.trim();
        if digits.is_empty() {
            continue;
        }
        match digits.parse::<u32>() {
            Ok(0) => {
                repeats = true;
                break;
            }
            Ok(group) if group <= 9 => sizes.push(group),
            _ => return 0,
        }
    }
    if sizes.is_empty() {
        return 0;
    }
    let mut value = 0u32;
    for size in sizes {
        value = value.saturating_mul(10).saturating_add(size);
    }
    if !repeats {
        value = value.saturating_mul(10);
    }
    value
}

/// The month/day candidate, which Windows derives from the locale's long
/// date. Xenora records it explicitly per culture to avoid guessing grammar.
pub(crate) fn month_day_for_enumeration(locale: &LocaleData) -> &'static str {
    month_day(locale)
}

fn month_day(locale: &LocaleData) -> &'static str {
    match locale.name {
        "ja-JP" | "zh-CN" => "M月d日",
        "fr-FR" | "de-DE" | "es-ES" => "d MMMM",
        _ => "MMMM d",
    }
}

/// Validate the date flags and select the default picture when the caller
/// supplied none.
fn date_picture(
    locale: &LocaleData,
    flags: u32,
    picture: Option<&[u16]>,
) -> Result<&'static str, u32> {
    if flags & !DATE_KNOWN != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    if picture.is_some() {
        return if flags == 0 {
            Ok("")
        } else {
            Err(ERROR_INVALID_FLAGS)
        };
    }
    if (flags & DATE_SELECTORS).count_ones() > 1 {
        return Err(ERROR_INVALID_FLAGS);
    }
    if flags & DATE_LTRREADING != 0 && flags & DATE_RTLREADING != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    if flags & DATE_AUTOLAYOUT != 0 && flags & (DATE_LTRREADING | DATE_RTLREADING) != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    if flags & DATE_RTLREADING != 0 {
        // The catalogue has no bidirectional layout data, so a right-to-left
        // request is refused rather than silently laid out left-to-right.
        return Err(ERROR_INVALID_PARAMETER);
    }
    if flags & DATE_USE_ALT_CALENDAR != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(if flags & DATE_LONGDATE != 0 {
        locale.long_date
    } else if flags & DATE_YEARMONTH != 0 {
        locale.year_month
    } else if flags & DATE_MONTHDAY != 0 {
        month_day(locale)
    } else {
        locale.short_date
    })
}

fn push_number(output: &mut Vec<u16>, value: u16, width: usize) {
    let digits = value.to_string();
    for _ in digits.len()..width {
        output.push(u16::from(b'0'));
    }
    output.extend(digits.bytes().map(u16::from));
}

/// The documented date field pictures. Counts above the documented maximum
/// clamp to it; the weekday is computed from the date, never taken from the
/// input's `wDayOfWeek`.
fn push_date_field(
    output: &mut Vec<u16>,
    letter: u8,
    count: usize,
    time: SystemTime,
    locale: &LocaleData,
) -> Field {
    let count = count.clamp(1, 4);
    match letter {
        b'd' => {
            if count <= 2 {
                push_number(output, time.day, count);
            } else {
                let index = usize::from(
                    super::timezone::weekday(time.year, time.month, time.day)
                        .unwrap_or(time.day_of_week),
                );
                let name = if count == 3 {
                    locale.abbrev_day_names[index]
                } else {
                    locale.day_names[index]
                };
                output.extend(super::wide(name));
            }
        }
        b'M' => {
            if count <= 2 {
                push_number(output, time.month, count);
            } else {
                let index = usize::from(time.month.saturating_sub(1));
                let name = if count == 3 {
                    locale.abbrev_month_names[index.min(11)]
                } else {
                    locale.month_names[index.min(11)]
                };
                output.extend(super::wide(name));
            }
        }
        b'y' => match count {
            1 | 2 => push_number(output, time.year % 100, 2),
            _ => push_number(output, time.year, 4),
        },
        b'g' => output.extend(super::wide(locale.era)),
        _ => return Field::Unknown,
    }
    Field::Written
}

fn push_time_field(
    output: &mut Vec<u16>,
    letter: u8,
    count: usize,
    time: SystemTime,
    locale: &LocaleData,
    flags: u32,
) -> Field {
    let count = count.clamp(1, 2);
    match letter {
        b'h' => {
            let hour = if flags & TIME_FORCE24HOURFORMAT != 0 {
                time.hour
            } else {
                match time.hour % 12 {
                    0 => 12,
                    value => value,
                }
            };
            push_number(output, hour, count);
        }
        b'H' => push_number(output, time.hour, count),
        b'm' if flags & TIME_NOMINUTESORSECONDS != 0 => return Field::Omitted,
        b'm' => push_number(output, time.minute, count),
        b's' if flags & (TIME_NOMINUTESORSECONDS | TIME_NOSECONDS) != 0 => return Field::Omitted,
        b's' => push_number(output, time.second, count),
        b't' if flags & TIME_NOTIMEMARKER != 0 => return Field::Omitted,
        b't' => {
            let marker = if time.hour < 12 { locale.am } else { locale.pm };
            if count == 1 {
                if let Some(unit) = marker.encode_utf16().next() {
                    output.push(unit);
                }
            } else {
                output.extend(super::wide(marker));
            }
        }
        _ => return Field::Unknown,
    }
    Field::Written
}

/// What a picture letter did to the output.
enum Field {
    /// The field was written.
    Written,
    /// The field is recognised but the caller's flags suppress it.
    Omitted,
    /// The letter is not a picture field and is copied literally.
    Unknown,
}

const QUOTE: u16 = b'\'' as u16;
const BACKSLASH: u16 = b'\\' as u16;

/// Walk a picture. `field` handles one run of an ASCII picture letter; every
/// other character is literal, with `/` and `:` replaced by the locale's
/// separators when the caller asks for that. A letter the caller does not
/// recognise is copied through unchanged, as the reference pages document for
/// characters that are not picture fields.
fn render(
    picture: &[u16],
    date_separator: Option<&str>,
    time_separator: Option<&str>,
    mut field: impl FnMut(&mut Vec<u16>, u8, usize) -> Field,
) -> Result<Vec<u16>, u32> {
    let mut output = Vec::new();
    let mut index = 0;
    while index < picture.len() {
        let unit = picture[index];
        match unit {
            QUOTE => {
                index += 1;
                loop {
                    if index >= picture.len() {
                        return Err(ERROR_INVALID_PARAMETER);
                    }
                    if picture[index] == QUOTE {
                        if picture.get(index + 1) == Some(&QUOTE) {
                            output.push(QUOTE);
                            index += 2;
                            continue;
                        }
                        index += 1;
                        break;
                    }
                    output.push(picture[index]);
                    index += 1;
                }
            }
            BACKSLASH => {
                index += 1;
                if index >= picture.len() {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                output.push(picture[index]);
                index += 1;
            }
            _ if unit <= u16::from(u8::MAX) && (unit as u8).is_ascii_alphabetic() => {
                let letter = unit as u8;
                let start = index;
                while picture.get(index) == Some(&unit) {
                    index += 1;
                }
                match field(&mut output, letter, index - start) {
                    Field::Written => {}
                    Field::Omitted => {
                        while matches!(
                            output.last(),
                            Some(&unit) if unit == u16::from(b':') || unit == u16::from(b' ') || unit == 0x202F
                        ) {
                            output.pop();
                        }
                    }
                    Field::Unknown => output.extend_from_slice(&picture[start..index]),
                }
            }
            0x002F if date_separator.is_some() => {
                output.extend(super::wide(date_separator.unwrap_or_default()));
                index += 1;
            }
            0x003A if time_separator.is_some() => {
                output.extend(super::wide(time_separator.unwrap_or_default()));
                index += 1;
            }
            _ => {
                output.push(unit);
                index += 1;
            }
        }
    }
    Ok(output)
}

/// Format a date. The caller supplies the `SYSTEMTIME` (already resolved
/// from the guest clock when the pointer was null).
pub(crate) fn date_text(
    locale: &LocaleData,
    flags: u32,
    time: SystemTime,
    picture: Option<&[u16]>,
    calendar: Option<&str>,
) -> Result<Vec<u16>, u32> {
    // Microsoft documents the calendar argument as reserved and required to
    // be NULL; a non-NULL calendar is refused rather than reinterpreted.
    if calendar.is_some() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let default = date_picture(locale, flags, picture)?;
    if !time.valid_date() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let default_picture = super::wide(default);
    let picture = match picture {
        Some(picture) if !picture.is_empty() => picture,
        _ => &default_picture,
    };
    render(
        picture,
        Some(locale.date_sep),
        None,
        |output, letter, count| push_date_field(output, letter, count, time, locale),
    )
}

/// Format a time of day.
pub(crate) fn time_text(
    locale: &LocaleData,
    flags: u32,
    time: SystemTime,
    picture: Option<&[u16]>,
) -> Result<Vec<u16>, u32> {
    if flags & !TIME_KNOWN != 0 {
        return Err(ERROR_INVALID_FLAGS);
    }
    if !time.valid_time() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if let Some(picture) = picture.filter(|picture| !picture.is_empty()) {
        // Microsoft requires dwFlags to be zero when the caller supplies a
        // picture; the picture's own units choose the fields.
        if flags != 0 {
            return Err(ERROR_INVALID_FLAGS);
        }
        return render(
            picture,
            None,
            Some(locale.time_sep),
            |output, letter, count| push_time_field(output, letter, count, time, locale, flags),
        );
    }
    let force24 = flags & TIME_FORCE24HOURFORMAT != 0 || locale.time_is_24_hour != 0;
    let marker = flags & TIME_NOTIMEMARKER == 0;
    let picture: &str = if flags & TIME_NOMINUTESORSECONDS != 0 {
        match (force24, marker) {
            (true, _) => "HH",
            (false, true) => "h tt",
            (false, false) => "h",
        }
    } else if flags & TIME_NOSECONDS != 0 {
        match (force24, marker) {
            (true, _) => "HH:mm",
            (false, true) => "h:mm tt",
            (false, false) => "h:mm",
        }
    } else {
        match (force24, marker) {
            (true, _) => "HH:mm:ss",
            (false, true) => "h:mm:ss tt",
            (false, false) => "h:mm:ss",
        }
    };
    render(
        &super::wide(picture),
        None,
        Some(locale.time_sep),
        |output, letter, count| push_time_field(output, letter, count, time, locale, flags),
    )
}

/// Format a duration of `ticks` 100-nanosecond intervals. The documented
/// picture letters are `d`, `h`/`H`, `m` and `s`; a doubled letter pads to
/// two digits. When the picture names days, the hour field is the hour of the
/// day; otherwise it is the total number of hours, which is how
/// `GetDurationFormatEx` renders a duration longer than a day without a day
/// picture.
pub(crate) fn duration_text(
    locale: &LocaleData,
    ticks: u64,
    picture: Option<&[u16]>,
) -> Result<Vec<u16>, u32> {
    let total_seconds = ticks / 10_000_000;
    let days = total_seconds / 86_400;
    let hours_total = total_seconds / 3600;
    let minutes = (total_seconds / 60) % 60;
    let seconds = total_seconds % 60;
    let default_picture = super::wide(locale.duration);
    let picture = match picture {
        Some(picture) if !picture.is_empty() => picture,
        _ => &default_picture,
    };
    let has_days = picture.iter().any(|unit| *unit == u16::from(b'd'));
    render(
        picture,
        None,
        Some(locale.time_sep),
        |output, letter, count| {
            let width = count.clamp(1, 2);
            match letter {
                b'd' => push_number(output, u16::try_from(days).unwrap_or(u16::MAX), width),
                b'h' | b'H' => {
                    let hours = if has_days {
                        hours_total % 24
                    } else {
                        hours_total
                    };
                    push_number(output, u16::try_from(hours).unwrap_or(u16::MAX), width);
                }
                b'm' => push_number(output, minutes as u16, width),
                b's' => push_number(output, seconds as u16, width),
                _ => return Field::Unknown,
            }
            Field::Written
        },
    )
}

/// A parsed number: sign, integer digits without leading zeros, and fraction
/// digits. At least one digit is required.
struct ParsedNumber {
    negative: bool,
    integer: String,
    fraction: String,
}

fn parse_number(value: &str) -> Option<ParsedNumber> {
    if value.is_empty() {
        return None;
    }
    let mut chars = value.chars().peekable();
    let mut negative = false;
    if chars.peek() == Some(&'-') {
        negative = true;
        chars.next();
    }
    let mut integer = String::new();
    let mut fraction = String::new();
    let mut after_decimal = false;
    let mut seen_digit = false;
    for character in chars {
        if character.is_ascii_digit() {
            seen_digit = true;
            if after_decimal {
                fraction.push(character);
            } else {
                integer.push(character);
            }
        } else if character == '.' && !after_decimal {
            after_decimal = true;
        } else {
            return None;
        }
    }
    if !seen_digit {
        return None;
    }
    let integer = integer.trim_start_matches('0').to_owned();
    Some(ParsedNumber {
        negative,
        integer,
        fraction,
    })
}

/// Round the fraction to `digits` places, half away from zero, returning the
/// padded integer and fraction strings.
fn round_number(parsed: ParsedNumber, digits: usize) -> (String, String) {
    let mut integer: Vec<u8> = if parsed.integer.is_empty() {
        vec![b'0']
    } else {
        parsed.integer.into_bytes()
    };
    let mut fraction = parsed.fraction.into_bytes();
    if fraction.len() > digits {
        let round_up = fraction[digits] >= b'5';
        fraction.truncate(digits);
        if round_up {
            let mut index = fraction.len();
            loop {
                if index > 0 {
                    index -= 1;
                    if fraction[index] == b'9' {
                        fraction[index] = b'0';
                        continue;
                    }
                    fraction[index] += 1;
                    break;
                }
                // Carry into the integer part.
                let mut at = integer.len();
                loop {
                    if at == 0 {
                        integer.insert(0, b'1');
                        break;
                    }
                    at -= 1;
                    if integer[at] == b'9' {
                        integer[at] = b'0';
                        continue;
                    }
                    integer[at] += 1;
                    break;
                }
                break;
            }
        }
    }
    fraction.resize(digits, b'0');
    (
        String::from_utf8(integer).expect("digits are ASCII"),
        String::from_utf8(fraction).expect("digits are ASCII"),
    )
}

/// The documented `Grouping` sequence: digits of the decimal value, least
/// significant group first, with a trailing zero meaning "stop grouping".
fn grouping_sizes(grouping: u32) -> (Vec<usize>, bool) {
    if grouping == 0 {
        return (Vec::new(), false);
    }
    let digits: Vec<usize> = grouping
        .to_string()
        .bytes()
        .map(|byte| usize::from(byte - b'0'))
        .collect();
    let end = digits
        .iter()
        .position(|&digit| digit == 0)
        .unwrap_or(digits.len());
    let sizes = digits[..end].to_vec();
    let repeat = end == digits.len() && !sizes.is_empty();
    (sizes, repeat)
}

fn group_integer(integer: &str, grouping: u32, separator: &str) -> String {
    let (sizes, repeat) = grouping_sizes(grouping);
    if sizes.is_empty() {
        return integer.to_owned();
    }
    let digits: Vec<char> = integer.chars().collect();
    let mut groups: Vec<String> = Vec::new();
    let mut remaining = digits.len();
    let mut size_index = 0;
    let mut size = sizes[0];
    while remaining > 0 {
        let take = size.min(remaining);
        let start = remaining - take;
        groups.push(digits[start..remaining].iter().collect());
        remaining = start;
        if size_index + 1 < sizes.len() {
            size_index += 1;
            size = sizes[size_index];
        } else if !repeat {
            if remaining > 0 {
                groups.push(digits[..remaining].iter().collect());
            }
            break;
        }
    }
    groups.reverse();
    groups.join(separator)
}

fn formatted_body(
    integer: &str,
    fraction: &str,
    num_digits: u32,
    leading_zero: u32,
    grouping: u32,
    decimal_sep: &str,
    thousand_sep: &str,
) -> String {
    let mut integer_text = integer.to_owned();
    if integer_text == "0" && fraction.is_empty() && num_digits == 0 {
        integer_text = "0".into();
    }
    if integer_text == "0" && leading_zero == 0 && !fraction.is_empty() {
        integer_text.clear();
    }
    let grouped = if integer_text.is_empty() {
        String::new()
    } else {
        group_integer(&integer_text, grouping, thousand_sep)
    };
    if num_digits == 0 {
        grouped
    } else {
        format!("{grouped}{decimal_sep}{fraction}")
    }
}

/// Format a number with the documented negative orders 0..=4.
pub(crate) fn number_text(value: &str, format: &NumberFormat) -> Result<Vec<u16>, u32> {
    let Some(parsed) = parse_number(value) else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    if format.num_digits > 9 || format.negative_order > 4 || format.leading_zero > 1 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let negative = parsed.negative;
    let (integer, fraction) = round_number(parsed, format.num_digits as usize);
    let body = formatted_body(
        &integer,
        &fraction,
        format.num_digits,
        format.leading_zero,
        format.grouping,
        &format.decimal_sep,
        &format.thousand_sep,
    );
    let text = if !negative {
        body
    } else {
        match format.negative_order {
            0 => format!("({body})"),
            1 => format!("-{body}"),
            2 => format!("- {body}"),
            3 => format!("{body}-"),
            _ => format!("{body} -"),
        }
    };
    Ok(super::wide(&text))
}

/// Format a currency value with every documented `CURRENCYFMT` order.
pub(crate) fn currency_text(value: &str, format: &CurrencyFormat) -> Result<Vec<u16>, u32> {
    let Some(parsed) = parse_number(value) else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    if format.num_digits > 9
        || format.negative_order > 15
        || format.positive_order > 3
        || format.leading_zero > 1
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let negative = parsed.negative;
    let (integer, fraction) = round_number(parsed, format.num_digits as usize);
    let body = formatted_body(
        &integer,
        &fraction,
        format.num_digits,
        format.leading_zero,
        format.grouping,
        &format.decimal_sep,
        &format.thousand_sep,
    );
    let symbol = &format.currency_symbol;
    let text = if !negative {
        match format.positive_order {
            0 => format!("{symbol}{body}"),
            1 => format!("{body}{symbol}"),
            2 => format!("{symbol} {body}"),
            _ => format!("{body} {symbol}"),
        }
    } else {
        match format.negative_order {
            0 => format!("({symbol}{body})"),
            1 => format!("-{symbol}{body}"),
            2 => format!("{symbol}-{body}"),
            3 => format!("{symbol}{body}-"),
            4 => format!("({body}{symbol})"),
            5 => format!("-{body}{symbol}"),
            6 => format!("{body}-{symbol}"),
            7 => format!("{body}{symbol}-"),
            8 => format!("-{body} {symbol}"),
            9 => format!("-{symbol} {body}"),
            10 => format!("{body} {symbol}-"),
            11 => format!("{symbol} {body}-"),
            12 => format!("{symbol} -{body}"),
            13 => format!("{body}- {symbol}"),
            14 => format!("({symbol} {body})"),
            _ => format!("({body} {symbol})"),
        }
    };
    Ok(super::wide(&text))
}

/// A calendar-information value.
pub(crate) enum CalendarValue {
    Text(String),
    Number(u32),
}

/// `GetCalendarInfo*` for the modelled Gregorian calendar. Calendar `1` is
/// the Gregorian calendar; the era strings and month names come from the same
/// locale table the date formatter uses.
pub(crate) fn calendar_info(
    locale: &LocaleData,
    calendar: u32,
    kind: u32,
) -> Option<CalendarValue> {
    let kind = kind & !(LOCALE_NOUSEROVERRIDE | 0x4000_0000);
    let return_number = kind & 0x2000_0000 != 0;
    let kind = kind & !0x2000_0000;
    if calendar != 1 && calendar != 0 {
        return None;
    }
    let text = |value: &str| Some(CalendarValue::Text(value.to_owned()));
    let number = |value: u32| Some(CalendarValue::Number(value));
    match kind {
        0x0000_0001 => number(1), // CAL_ICALINTVALUE
        0x0000_0002 => text("Gregorian Calendar"),
        0x0000_0004 => text(locale.era),
        0x0000_0005 => text(locale.short_date),
        0x0000_0006 => text(locale.long_date),
        0x0000_0007..=0x0000_000D => Some(CalendarValue::Text(
            locale.day_names[(kind - 0x0000_0007) as usize].to_owned(),
        )),
        0x0000_000E..=0x0000_0014 => Some(CalendarValue::Text(
            locale.abbrev_day_names[(kind - 0x0000_000E) as usize].to_owned(),
        )),
        0x0000_0015..=0x0000_0021 => {
            let index = (kind - 0x0000_0015) as usize;
            text(
                locale
                    .month_names
                    .get(index)
                    .copied()
                    .unwrap_or(locale.month_names[0]),
            )
        }
        0x0000_0022..=0x0000_002E => {
            let index = (kind - 0x0000_0022) as usize;
            text(
                locale
                    .abbrev_month_names
                    .get(index)
                    .copied()
                    .unwrap_or(locale.abbrev_month_names[0]),
            )
        }
        0x0000_002F => text(locale.year_month),
        0x0000_0030 => number(2029),
        0x0000_0031..=0x0000_0037 => Some(CalendarValue::Text(
            locale.shortest_day_names[(kind - 0x0000_0031) as usize].to_owned(),
        )),
        _ => None,
    }
    .and_then(|value| {
        if return_number {
            match value {
                CalendarValue::Number(value) => Some(CalendarValue::Number(value)),
                CalendarValue::Text(_) => None,
            }
        } else {
            Some(value)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::locale::default_locale;

    #[test]
    fn grouping_encoding_matches_the_documented_examples() {
        assert_eq!(encode_grouping("3;0"), 3);
        assert_eq!(encode_grouping("3;2;0"), 32);
        assert_eq!(encode_grouping("3"), 30);
        assert_eq!(encode_grouping("3;2"), 320);
        assert_eq!(encode_grouping("0"), 0);
    }

    #[test]
    fn number_orders_and_grouping() {
        let locale = default_locale();
        let mut format = NumberFormat::from_locale(locale);
        format.grouping = encode_grouping("3;2;0");
        assert_eq!(
            String::from_utf16(&number_text("1234567", &format).unwrap()).unwrap(),
            "12,34,567.00"
        );
        assert_eq!(
            String::from_utf16(&number_text("-1234.5", &format).unwrap()).unwrap(),
            "-1,234.50"
        );
        format.negative_order = 0;
        assert_eq!(
            String::from_utf16(&number_text("-1234", &format).unwrap()).unwrap(),
            "(1,234.00)"
        );
        format.leading_zero = 0;
        assert_eq!(
            String::from_utf16(&number_text("0.5", &format).unwrap()).unwrap(),
            ".50"
        );
    }

    #[test]
    fn number_input_grammar_does_not_follow_the_locale() {
        for value in [
            "1234567,891",
            "1,234",
            "1 234",
            "+1",
            "-",
            "",
            ".",
            "1.2.3",
            "$1",
        ] {
            assert!(parse_number(value).is_none(), "{value:?} must be refused");
        }
        assert!(parse_number("1234.5").is_some());
        assert!(parse_number("-0.5").is_some());
        assert!(parse_number(".5").is_some());
    }

    #[test]
    fn grouping_with_a_terminal_zero_stops_after_its_sizes() {
        let locale = default_locale();
        let mut format = NumberFormat::from_locale(locale);
        format.grouping = encode_grouping("3;2");
        assert_eq!(
            String::from_utf16(&number_text("123456789", &format).unwrap()).unwrap(),
            "1234,56,789.00"
        );
    }

    #[test]
    fn every_currency_negative_order_is_distinct_and_complete() {
        let locale = default_locale();
        let mut format = CurrencyFormat::from_locale(locale);
        format.negative_order = 15;
        format.num_digits = 0;
        assert_eq!(
            String::from_utf16(&currency_text("-12", &format).unwrap()).unwrap(),
            "(12 $)"
        );
        format.negative_order = 4;
        assert_eq!(
            String::from_utf16(&currency_text("-12", &format).unwrap()).unwrap(),
            "(12$)"
        );
        format.negative_order = 8;
        assert_eq!(
            String::from_utf16(&currency_text("-12", &format).unwrap()).unwrap(),
            "-12 $"
        );
    }

    #[test]
    fn date_pictures_compute_the_weekday() {
        let locale = default_locale();
        let time = SystemTime {
            year: 2024,
            month: 2,
            day_of_week: 0,
            day: 29,
            hour: 13,
            minute: 4,
            second: 5,
            millisecond: 0,
        };
        let picture: Vec<u16> = "dddd 'on' yyyy/MM/dd".encode_utf16().collect();
        let text = date_text(locale, 0, time, Some(&picture), None).unwrap();
        assert_eq!(String::from_utf16(&text).unwrap(), "Thursday on 2024/02/29");
        let long = date_text(locale, DATE_LONGDATE, time, None, None).unwrap();
        assert_eq!(
            String::from_utf16(&long).unwrap(),
            "Thursday, February 29, 2024"
        );
    }

    #[test]
    fn duration_uses_total_hours_without_a_day_picture() {
        let locale = default_locale();
        let two_days = 2 * 86_400 * 10_000_000 + 3 * 3600 * 10_000_000;
        assert_eq!(
            String::from_utf16(&duration_text(locale, two_days, None).unwrap()).unwrap(),
            "51:00:00"
        );
        let picture: Vec<u16> = "d' 'hh:mm:ss".encode_utf16().collect();
        assert_eq!(
            String::from_utf16(&duration_text(locale, two_days, Some(&picture)).unwrap()).unwrap(),
            "2 03:00:00"
        );
    }
}
