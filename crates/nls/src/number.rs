// SPDX-License-Identifier: GPL-3.0-or-later
//! ASCII decimal arithmetic avoids binary floating-point rounding. Order
//! modes follow public NUMBERFMTW and CURRENCYFMTW documentation.
//! https://learn.microsoft.com/en-us/windows/win32/api/winnls/ns-winnls-numberfmtw
//! https://learn.microsoft.com/en-us/windows/win32/api/winnls/ns-winnls-currencyfmtw
//! https://learn.microsoft.com/en-us/windows/win32/api/winnls/nf-winnls-getnumberformatex
use crate::{NlsError, locale::Locale};

#[derive(Clone, Debug)]
pub struct NumberFormat<'a> {
    pub digits: u32,
    pub leading_zero: bool,
    pub grouping: u32,
    pub decimal: &'a str,
    pub thousand: &'a str,
    pub negative_order: u32,
}
#[derive(Clone, Debug)]
pub struct CurrencyFormat<'a> {
    pub digits: u32,
    pub leading_zero: bool,
    pub grouping: u32,
    pub decimal: &'a str,
    pub thousand: &'a str,
    pub negative_order: u32,
    pub positive_order: u32,
    pub symbol: &'a str,
}
impl<'a> NumberFormat<'a> {
    pub fn for_locale(locale: &'a Locale) -> Self {
        Self {
            digits: locale.number_digits,
            leading_zero: true,
            grouping: locale.grouping,
            decimal: locale.decimal,
            thousand: locale.thousand,
            negative_order: locale.negative_number,
        }
    }
}
impl<'a> CurrencyFormat<'a> {
    pub fn for_locale(locale: &'a Locale) -> Self {
        Self {
            digits: locale.currency_digits,
            leading_zero: true,
            grouping: locale.grouping,
            decimal: locale.decimal,
            thousand: locale.thousand,
            negative_order: locale.negative_currency,
            positive_order: locale.positive_currency,
            symbol: locale.currency,
        }
    }
}

fn magnitude(value: &str, format: &NumberFormat<'_>) -> Result<(bool, String), NlsError> {
    // Bound allocations and restrict separators to the documented length and
    // nonnumeric form. The grouping decimal digits encode successive widths,
    // with the last width repeated (e.g. 32 -> 3,2,2,...).
    if format.digits > 9
        || format.grouping > 999
        || value.len() > 1_048_576
        || format.decimal.encode_utf16().count() > 3
        || format.thousand.encode_utf16().count() > 3
        || format
            .decimal
            .chars()
            .chain(format.thousand.chars())
            .any(|c| c.is_ascii_digit() || c == '\0')
        || (format.digits != 0 && format.decimal.is_empty())
        || (!format.decimal.is_empty() && format.decimal == format.thousand)
        || (format.grouping != 0 && format.thousand.is_empty())
    {
        return Err(NlsError::InvalidParameter);
    }
    let grouping: Vec<usize> = if format.grouping == 0 {
        Vec::new()
    } else {
        format
            .grouping
            .to_string()
            .bytes()
            .map(|b| usize::from(b - b'0'))
            .collect()
    };
    if grouping
        .iter()
        .take(grouping.len().saturating_sub(1))
        .any(|width| *width == 0)
    {
        return Err(NlsError::InvalidParameter);
    }
    let (negative, value) = match value.as_bytes().first() {
        Some(b'-') => (true, &value[1..]),
        _ => (false, value),
    };
    let (integer, fraction) = value.split_once('.').unwrap_or((value, ""));
    if integer.is_empty() && fraction.is_empty()
        || !integer
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(NlsError::InvalidParameter);
    }
    let digits = format.digits as usize;
    let integer = integer.trim_start_matches('0');
    let mut rounded: Vec<u8> = if integer.is_empty() {
        vec![b'0']
    } else {
        integer.as_bytes().to_vec()
    };
    rounded.extend(fraction.bytes().take(digits));
    rounded.extend(std::iter::repeat_n(
        b'0',
        digits.saturating_sub(fraction.len()),
    ));
    if fraction.as_bytes().get(digits).is_some_and(|b| *b >= b'5') {
        let mut carry = true;
        for digit in rounded.iter_mut().rev() {
            if *digit < b'9' {
                *digit += 1;
                carry = false;
                break;
            }
            *digit = b'0';
        }
        if carry {
            rounded.insert(0, b'1');
        }
    }
    let split = rounded.len() - digits;
    let integer = &rounded[..split];
    let mut output = String::new();
    if format.leading_zero || integer != b"0" || digits == 0 {
        if grouping.is_empty() {
            output.extend(integer.iter().map(|b| char::from(*b)));
        } else {
            let mut groups = Vec::new();
            let mut end = split;
            let mut index = 0;
            while end > 0 {
                let size = grouping[index.min(grouping.len() - 1)];
                let start = if size == 0 {
                    0
                } else {
                    end.saturating_sub(size)
                };
                groups.push(
                    std::str::from_utf8(&integer[start..end])
                        .map_err(|_| NlsError::InvalidParameter)?,
                );
                end = start;
                index += 1;
            }
            for (index, group) in groups.iter().rev().enumerate() {
                if index != 0 {
                    output.push_str(format.thousand);
                }
                output.push_str(group);
            }
        }
    }
    if digits != 0 {
        output.push_str(format.decimal);
        output.extend(rounded[split..].iter().map(|b| char::from(*b)));
    }
    Ok((negative, output))
}
pub fn number_format(value: &str, format: &NumberFormat<'_>) -> Result<String, NlsError> {
    if format.negative_order > 4 {
        return Err(NlsError::InvalidParameter);
    }
    let (negative, n) = magnitude(value, format)?;
    if !negative {
        return Ok(n);
    }
    Ok(match format.negative_order {
        0 => format!("({n})"),
        1 => format!("-{n}"),
        2 => format!("- {n}"),
        3 => format!("{n}-"),
        4 => format!("{n} -"),
        _ => return Err(NlsError::InvalidParameter),
    })
}
pub fn currency_format(value: &str, format: &CurrencyFormat<'_>) -> Result<String, NlsError> {
    if format.negative_order > 15
        || format.positive_order > 3
        || format.symbol.encode_utf16().count() > 5
        || format.symbol.contains('\0')
    {
        return Err(NlsError::InvalidParameter);
    }
    let (negative, n) = magnitude(
        value,
        &NumberFormat {
            digits: format.digits,
            leading_zero: format.leading_zero,
            grouping: format.grouping,
            decimal: format.decimal,
            thousand: format.thousand,
            negative_order: 0,
        },
    )?;
    let s = format.symbol;
    Ok(if negative {
        match format.negative_order {
            0 => format!("({s}{n})"),
            1 => format!("-{s}{n}"),
            2 => format!("{s}-{n}"),
            3 => format!("{s}{n}-"),
            4 => format!("({n}{s})"),
            5 => format!("-{n}{s}"),
            6 => format!("{n}-{s}"),
            7 => format!("{n}{s}-"),
            8 => format!("-{n} {s}"),
            9 => format!("-{s} {n}"),
            10 => format!("{n} {s}-"),
            11 => format!("{s} {n}-"),
            12 => format!("{s} -{n}"),
            13 => format!("{n}- {s}"),
            14 => format!("({s} {n})"),
            15 => format!("({n} {s})"),
            _ => return Err(NlsError::InvalidParameter),
        }
    } else {
        match format.positive_order {
            0 => format!("{s}{n}"),
            1 => format!("{n}{s}"),
            2 => format!("{s} {n}"),
            3 => format!("{n} {s}"),
            _ => return Err(NlsError::InvalidParameter),
        }
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::locale::by_name;
    #[test]
    fn rounding_and_groups() {
        let mut f = NumberFormat::for_locale(by_name("en-US").unwrap());
        assert_eq!(number_format("999.995", &f).unwrap(), "1,000.00");
        assert_eq!(number_format("-0.125", &f).unwrap(), "-0.13");
        f.grouping = 32;
        assert_eq!(
            number_format("123456789.999", &f).unwrap(),
            "12,34,56,790.00"
        );
        for invalid in [
            "", "-", ".", "1.2.3", "1,000", " 1", "NaN", "1e2", "１", "+1",
        ] {
            assert_eq!(number_format(invalid, &f), Err(NlsError::InvalidParameter));
        }
    }
    #[test]
    fn all_number_orders_and_grouping() {
        let mut f = NumberFormat::for_locale(by_name("en-US").unwrap());
        f.grouping = 0;
        let expected = [
            "(1234.50)",
            "-1234.50",
            "- 1234.50",
            "1234.50-",
            "1234.50 -",
        ];
        for (i, answer) in expected.iter().enumerate() {
            f.negative_order = i as u32;
            assert_eq!(number_format("-1234.5", &f).unwrap(), *answer);
        }
        f.leading_zero = false;
        assert_eq!(number_format("0.2", &f).unwrap(), ".20");
        f.grouping = 30;
        assert_eq!(number_format("123456789", &f).unwrap(), "123456,789.00");
    }
    #[test]
    fn malformed_ascii_decimal_replay() {
        let format = NumberFormat::for_locale(by_name("en-US").unwrap());
        let mut random = 0x782b_dac9u32;
        for _ in 0..10_000 {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let len = (random >> 16) as usize % 64;
            let mut value = String::from("1");
            for _ in 0..len {
                random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                value.push(char::from(b'0' + ((random >> 16) % 10) as u8));
            }
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let index = (random >> 16) as usize % (value.len() + 1);
            value.insert(index, 'e');
            assert_eq!(
                number_format(&value, &format),
                Err(NlsError::InvalidParameter)
            );
        }
    }

    #[test]
    fn every_currency_order() {
        let mut f = CurrencyFormat::for_locale(by_name("en-US").unwrap());
        let expected = [
            "($1.23)", "-$1.23", "$-1.23", "$1.23-", "(1.23$)", "-1.23$", "1.23-$", "1.23$-",
            "-1.23 $", "-$ 1.23", "1.23 $-", "$ 1.23-", "$ -1.23", "1.23- $", "($ 1.23)",
            "(1.23 $)",
        ];
        for (i, answer) in expected.iter().enumerate() {
            f.negative_order = i as u32;
            assert_eq!(currency_format("-1.23", &f).unwrap(), *answer);
        }
        for (i, answer) in ["$1.23", "1.23$", "$ 1.23", "1.23 $"].iter().enumerate() {
            f.positive_order = i as u32;
            assert_eq!(currency_format("1.23", &f).unwrap(), *answer);
        }
    }
}
