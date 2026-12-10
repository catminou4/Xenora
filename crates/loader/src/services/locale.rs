// SPDX-License-Identifier: GPL-3.0-or-later

//! The locale catalogue of the runtime.
//!
//! Xenora models a fixed, representative set of Windows locales rather than a
//! copy of the host's regional settings: the invariant locale, English
//! (United States), English (United Kingdom), French (France), German
//! (Germany), Spanish (Spain), Japanese (Japan) and Chinese (Simplified,
//! China). The values are the documented public locale data of those cultures
//! (Microsoft's locale pages and the Unicode CLDR data they describe), chosen
//! once at build time so a guest sees the same answer on every machine.
//!
//! The catalogue is deliberately not the full Windows locale database. A name
//! or LCID it does not carry is refused with `ERROR_INVALID_PARAMETER` rather
//! than answered with another culture's data, and `docs/runtime/nls-timezone.md`
//! records the scope. The default user and system locale is en-US, preserving
//! the behaviour the runtime had when only that locale existed.

/// The LCID and LANGID of en-US, as Microsoft's locale documentation lists.
pub(super) const EN_US: u32 = 0x0409;

/// The LCID of the invariant locale.
pub(super) const INVARIANT: u32 = 0x007F;

/// The locale's name in the BCP 47 form the Ex functions take.
pub(super) const EN_US_NAME: &[u16] = &[
    b'e' as u16,
    b'n' as u16,
    b'-' as u16,
    b'U' as u16,
    b'S' as u16,
    0,
];

/// One modelled locale. Every string is UTF-16-transcoded by the callers from
/// this UTF-8 text; no host locale API is involved.
#[derive(Clone, Copy)]
pub(super) struct LocaleData {
    pub name: &'static str,
    pub lcid: u32,
    pub langid: u32,
    pub language: &'static str,
    pub english_language: &'static str,
    pub abbrev_language: &'static str,
    pub country: &'static str,
    pub english_country: &'static str,
    pub abbrev_country: &'static str,
    pub iso639: &'static str,
    pub iso3166: &'static str,
    pub iso639_2: &'static str,
    pub iso3166_2: &'static str,
    pub list_sep: &'static str,
    pub decimal: &'static str,
    pub thousand: &'static str,
    pub grouping: &'static str,
    pub digits: u32,
    pub leading_zero: u32,
    pub neg_number: u32,
    pub native_digits: &'static str,
    pub currency: &'static str,
    pub intl_symbol: &'static str,
    pub mon_decimal: &'static str,
    pub mon_thousand: &'static str,
    pub mon_grouping: &'static str,
    pub currency_digits: u32,
    pub currency_positive: u32,
    pub currency_negative: u32,
    pub eng_currency_name: &'static str,
    pub native_currency_name: &'static str,
    pub date_sep: &'static str,
    pub time_sep: &'static str,
    pub short_date: &'static str,
    pub long_date: &'static str,
    pub time_format: &'static str,
    pub short_time: &'static str,
    pub am: &'static str,
    pub pm: &'static str,
    pub day_names: [&'static str; 7],
    pub abbrev_day_names: [&'static str; 7],
    pub shortest_day_names: [&'static str; 7],
    pub month_names: [&'static str; 12],
    pub abbrev_month_names: [&'static str; 12],
    pub year_month: &'static str,
    pub duration: &'static str,
    pub era: &'static str,
    pub first_day: u32,
    pub first_week: u32,
    pub measure: u32,
    pub code_page: u32,
    pub ansi_code_page: u32,
    pub mac_code_page: u32,
    pub calendar_type: u32,
    pub reading_layout: u32,
    pub digit_substitution: u32,
    pub paper_size: u32,
    pub date_order: u32,
    pub time_is_24_hour: u32,
    pub century: u32,
    pub time_leading_zero: u32,
    pub day_leading_zero: u32,
    pub month_leading_zero: u32,
    pub country_code: u32,
}

const EN_US_DATA: LocaleData = LocaleData {
    name: "en-US",
    lcid: EN_US,
    langid: 0x0409,
    language: "English (United States)",
    english_language: "English",
    abbrev_language: "ENU",
    country: "United States",
    english_country: "United States",
    abbrev_country: "USA",
    iso639: "en",
    iso3166: "US",
    iso639_2: "eng",
    iso3166_2: "USA",
    list_sep: ",",
    decimal: ".",
    thousand: ",",
    grouping: "3;0",
    digits: 2,
    leading_zero: 1,
    neg_number: 1,
    native_digits: "0123456789",
    currency: "$",
    intl_symbol: "USD",
    mon_decimal: ".",
    mon_thousand: ",",
    mon_grouping: "3;0",
    currency_digits: 2,
    currency_positive: 0,
    currency_negative: 0,
    eng_currency_name: "US Dollar",
    native_currency_name: "US Dollar",
    date_sep: "/",
    time_sep: ":",
    short_date: "M/d/yyyy",
    long_date: "dddd, MMMM d, yyyy",
    time_format: "h:mm:ss tt",
    short_time: "h:mm tt",
    am: "AM",
    pm: "PM",
    day_names: [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ],
    abbrev_day_names: ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"],
    shortest_day_names: ["S", "M", "T", "W", "T", "F", "S"],
    month_names: [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    abbrev_month_names: [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ],
    year_month: "MMMM yyyy",
    duration: "hh:mm:ss",
    era: "A.D.",
    first_day: 0,
    first_week: 0,
    measure: 0,
    code_page: 437,
    ansi_code_page: 1252,
    mac_code_page: 10000,
    calendar_type: 1,
    reading_layout: 0,
    digit_substitution: 1,
    paper_size: 1,
    date_order: 0,
    time_is_24_hour: 0,
    century: 1,
    time_leading_zero: 0,
    day_leading_zero: 0,
    month_leading_zero: 0,
    country_code: 1,
};

const EN_GB_DATA: LocaleData = LocaleData {
    name: "en-GB",
    lcid: 0x0809,
    langid: 0x0809,
    language: "English (United Kingdom)",
    english_language: "English",
    abbrev_language: "ENG",
    country: "United Kingdom",
    english_country: "United Kingdom",
    abbrev_country: "GBR",
    iso639: "en",
    iso3166: "GB",
    iso639_2: "eng",
    iso3166_2: "GBR",
    list_sep: ",",
    decimal: ".",
    thousand: ",",
    grouping: "3;0",
    digits: 2,
    leading_zero: 1,
    neg_number: 1,
    native_digits: "0123456789",
    currency: "£",
    intl_symbol: "GBP",
    mon_decimal: ".",
    mon_thousand: ",",
    mon_grouping: "3;0",
    currency_digits: 2,
    currency_positive: 0,
    currency_negative: 1,
    eng_currency_name: "British Pound",
    native_currency_name: "British Pound",
    date_sep: "/",
    time_sep: ":",
    short_date: "dd/MM/yyyy",
    long_date: "dd MMMM yyyy",
    time_format: "HH:mm:ss",
    short_time: "HH:mm",
    am: "AM",
    pm: "PM",
    day_names: [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ],
    abbrev_day_names: ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"],
    shortest_day_names: ["S", "M", "T", "W", "T", "F", "S"],
    month_names: [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    abbrev_month_names: [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ],
    year_month: "MMMM yyyy",
    duration: "hh:mm:ss",
    era: "A.D.",
    first_day: 1,
    first_week: 1,
    measure: 1,
    code_page: 850,
    ansi_code_page: 1252,
    mac_code_page: 10000,
    calendar_type: 1,
    reading_layout: 0,
    digit_substitution: 1,
    paper_size: 9,
    date_order: 1,
    time_is_24_hour: 1,
    century: 1,
    time_leading_zero: 1,
    day_leading_zero: 1,
    month_leading_zero: 1,
    country_code: 44,
};

const FR_FR_DATA: LocaleData = LocaleData {
    name: "fr-FR",
    lcid: 0x040C,
    langid: 0x040C,
    language: "Français (France)",
    english_language: "French",
    abbrev_language: "FRA",
    country: "France",
    english_country: "France",
    abbrev_country: "FRA",
    iso639: "fr",
    iso3166: "FR",
    iso639_2: "fra",
    iso3166_2: "FRA",
    list_sep: ";",
    decimal: ",",
    thousand: "\u{202f}",
    grouping: "3;0",
    digits: 2,
    leading_zero: 1,
    neg_number: 1,
    native_digits: "0123456789",
    currency: "€",
    intl_symbol: "EUR",
    mon_decimal: ",",
    mon_thousand: "\u{202f}",
    mon_grouping: "3;0",
    currency_digits: 2,
    currency_positive: 3,
    currency_negative: 8,
    eng_currency_name: "Euro",
    native_currency_name: "Euro",
    date_sep: "/",
    time_sep: ":",
    short_date: "dd/MM/yyyy",
    long_date: "dddd d MMMM yyyy",
    time_format: "HH:mm:ss",
    short_time: "HH:mm",
    am: "AM",
    pm: "PM",
    day_names: [
        "dimanche", "lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi",
    ],
    abbrev_day_names: ["dim.", "lun.", "mar.", "mer.", "jeu.", "ven.", "sam."],
    shortest_day_names: ["D", "L", "M", "M", "J", "V", "S"],
    month_names: [
        "janvier",
        "février",
        "mars",
        "avril",
        "mai",
        "juin",
        "juillet",
        "août",
        "septembre",
        "octobre",
        "novembre",
        "décembre",
    ],
    abbrev_month_names: [
        "janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.",
        "déc.",
    ],
    year_month: "MMMM yyyy",
    duration: "hh:mm:ss",
    era: "ap. J.-C.",
    first_day: 1,
    first_week: 1,
    measure: 1,
    code_page: 850,
    ansi_code_page: 1252,
    mac_code_page: 10000,
    calendar_type: 1,
    reading_layout: 0,
    digit_substitution: 1,
    paper_size: 9,
    date_order: 1,
    time_is_24_hour: 1,
    century: 1,
    time_leading_zero: 1,
    day_leading_zero: 1,
    month_leading_zero: 1,
    country_code: 33,
};

const DE_DE_DATA: LocaleData = LocaleData {
    name: "de-DE",
    lcid: 0x0407,
    langid: 0x0407,
    language: "Deutsch (Deutschland)",
    english_language: "German",
    abbrev_language: "DEU",
    country: "Deutschland",
    english_country: "Germany",
    abbrev_country: "DEU",
    iso639: "de",
    iso3166: "DE",
    iso639_2: "deu",
    iso3166_2: "DEU",
    list_sep: ";",
    decimal: ",",
    thousand: ".",
    grouping: "3;0",
    digits: 2,
    leading_zero: 1,
    neg_number: 1,
    native_digits: "0123456789",
    currency: "€",
    intl_symbol: "EUR",
    mon_decimal: ",",
    mon_thousand: ".",
    mon_grouping: "3;0",
    currency_digits: 2,
    currency_positive: 3,
    currency_negative: 8,
    eng_currency_name: "Euro",
    native_currency_name: "Euro",
    date_sep: ".",
    time_sep: ":",
    short_date: "dd.MM.yyyy",
    long_date: "dddd, d. MMMM yyyy",
    time_format: "HH:mm:ss",
    short_time: "HH:mm",
    am: "",
    pm: "",
    day_names: [
        "Sonntag",
        "Montag",
        "Dienstag",
        "Mittwoch",
        "Donnerstag",
        "Freitag",
        "Samstag",
    ],
    abbrev_day_names: ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"],
    shortest_day_names: ["S", "M", "D", "M", "D", "F", "S"],
    month_names: [
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ],
    abbrev_month_names: [
        "Jan", "Feb", "Mär", "Apr", "Mai", "Jun", "Jul", "Aug", "Sep", "Okt", "Nov", "Dez",
    ],
    year_month: "MMMM yyyy",
    duration: "hh:mm:ss",
    era: "n. Chr.",
    first_day: 1,
    first_week: 1,
    measure: 1,
    code_page: 850,
    ansi_code_page: 1252,
    mac_code_page: 10000,
    calendar_type: 1,
    reading_layout: 0,
    digit_substitution: 1,
    paper_size: 9,
    date_order: 1,
    time_is_24_hour: 1,
    century: 1,
    time_leading_zero: 1,
    day_leading_zero: 1,
    month_leading_zero: 1,
    country_code: 49,
};

const ES_ES_DATA: LocaleData = LocaleData {
    name: "es-ES",
    lcid: 0x0C0A,
    langid: 0x0C0A,
    language: "Español (España)",
    english_language: "Spanish",
    abbrev_language: "ESP",
    country: "España",
    english_country: "Spain",
    abbrev_country: "ESP",
    iso639: "es",
    iso3166: "ES",
    iso639_2: "spa",
    iso3166_2: "ESP",
    list_sep: ";",
    decimal: ",",
    thousand: ".",
    grouping: "3;0",
    digits: 2,
    leading_zero: 1,
    neg_number: 1,
    native_digits: "0123456789",
    currency: "€",
    intl_symbol: "EUR",
    mon_decimal: ",",
    mon_thousand: ".",
    mon_grouping: "3;0",
    currency_digits: 2,
    currency_positive: 3,
    currency_negative: 8,
    eng_currency_name: "Euro",
    native_currency_name: "Euro",
    date_sep: "/",
    time_sep: ":",
    short_date: "dd/MM/yyyy",
    long_date: "dddd, d 'de' MMMM 'de' yyyy",
    time_format: "H:mm:ss",
    short_time: "H:mm",
    am: "",
    pm: "",
    day_names: [
        "domingo",
        "lunes",
        "martes",
        "miércoles",
        "jueves",
        "viernes",
        "sábado",
    ],
    abbrev_day_names: ["dom", "lun", "mar", "mié", "jue", "vie", "sáb"],
    shortest_day_names: ["D", "L", "M", "X", "J", "V", "S"],
    month_names: [
        "enero",
        "febrero",
        "marzo",
        "abril",
        "mayo",
        "junio",
        "julio",
        "agosto",
        "septiembre",
        "octubre",
        "noviembre",
        "diciembre",
    ],
    abbrev_month_names: [
        "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sep", "oct", "nov", "dic",
    ],
    year_month: "MMMM 'de' yyyy",
    duration: "hh:mm:ss",
    era: "d. C.",
    first_day: 1,
    first_week: 1,
    measure: 1,
    code_page: 850,
    ansi_code_page: 1252,
    mac_code_page: 10000,
    calendar_type: 1,
    reading_layout: 0,
    digit_substitution: 1,
    paper_size: 9,
    date_order: 1,
    time_is_24_hour: 1,
    century: 1,
    time_leading_zero: 0,
    day_leading_zero: 1,
    month_leading_zero: 1,
    country_code: 34,
};

const JA_JP_DATA: LocaleData = LocaleData {
    name: "ja-JP",
    lcid: 0x0411,
    langid: 0x0411,
    language: "日本語 (日本)",
    english_language: "Japanese",
    abbrev_language: "JPN",
    country: "日本",
    english_country: "Japan",
    abbrev_country: "JPN",
    iso639: "ja",
    iso3166: "JP",
    iso639_2: "jpn",
    iso3166_2: "JPN",
    list_sep: "、",
    decimal: ".",
    thousand: ",",
    grouping: "3;0",
    digits: 2,
    leading_zero: 1,
    neg_number: 1,
    native_digits: "0123456789",
    currency: "¥",
    intl_symbol: "JPY",
    mon_decimal: ".",
    mon_thousand: ",",
    mon_grouping: "3;0",
    currency_digits: 0,
    currency_positive: 0,
    currency_negative: 1,
    eng_currency_name: "Japanese Yen",
    native_currency_name: "日本円",
    date_sep: "/",
    time_sep: ":",
    short_date: "yyyy/MM/dd",
    long_date: "yyyy年M月d日dddd",
    time_format: "H:mm:ss",
    short_time: "H:mm",
    am: "午前",
    pm: "午後",
    day_names: [
        "日曜日",
        "月曜日",
        "火曜日",
        "水曜日",
        "木曜日",
        "金曜日",
        "土曜日",
    ],
    abbrev_day_names: ["日", "月", "火", "水", "木", "金", "土"],
    shortest_day_names: ["日", "月", "火", "水", "木", "金", "土"],
    month_names: [
        "1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月",
    ],
    abbrev_month_names: [
        "1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月",
    ],
    year_month: "yyyy年M月",
    duration: "hh:mm:ss",
    era: "西暦",
    first_day: 0,
    first_week: 0,
    measure: 1,
    code_page: 932,
    ansi_code_page: 932,
    mac_code_page: 10001,
    calendar_type: 1,
    reading_layout: 0,
    digit_substitution: 1,
    paper_size: 9,
    date_order: 2,
    time_is_24_hour: 1,
    century: 1,
    time_leading_zero: 0,
    day_leading_zero: 0,
    month_leading_zero: 1,
    country_code: 81,
};

const ZH_CN_DATA: LocaleData = LocaleData {
    name: "zh-CN",
    lcid: 0x0804,
    langid: 0x0804,
    language: "中文(中国)",
    english_language: "Chinese (Simplified)",
    abbrev_language: "CHS",
    country: "中国",
    english_country: "China",
    abbrev_country: "CHN",
    iso639: "zh",
    iso3166: "CN",
    iso639_2: "zho",
    iso3166_2: "CHN",
    list_sep: "、",
    decimal: ".",
    thousand: ",",
    grouping: "3;0",
    digits: 2,
    leading_zero: 1,
    neg_number: 1,
    native_digits: "0123456789",
    currency: "¥",
    intl_symbol: "CNY",
    mon_decimal: ".",
    mon_thousand: ",",
    mon_grouping: "3;0",
    currency_digits: 2,
    currency_positive: 0,
    currency_negative: 1,
    eng_currency_name: "Chinese Yuan",
    native_currency_name: "人民币",
    date_sep: "/",
    time_sep: ":",
    short_date: "yyyy/M/d",
    long_date: "yyyy年M月d日",
    time_format: "H:mm:ss",
    short_time: "H:mm",
    am: "上午",
    pm: "下午",
    day_names: [
        "星期日",
        "星期一",
        "星期二",
        "星期三",
        "星期四",
        "星期五",
        "星期六",
    ],
    abbrev_day_names: ["周日", "周一", "周二", "周三", "周四", "周五", "周六"],
    shortest_day_names: ["日", "一", "二", "三", "四", "五", "六"],
    month_names: [
        "一月",
        "二月",
        "三月",
        "四月",
        "五月",
        "六月",
        "七月",
        "八月",
        "九月",
        "十月",
        "十一月",
        "十二月",
    ],
    abbrev_month_names: [
        "1月", "2月", "3月", "4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月",
    ],
    year_month: "yyyy年M月",
    duration: "hh:mm:ss",
    era: "公元",
    first_day: 0,
    first_week: 0,
    measure: 1,
    code_page: 936,
    ansi_code_page: 936,
    mac_code_page: 10008,
    calendar_type: 1,
    reading_layout: 0,
    digit_substitution: 1,
    paper_size: 9,
    date_order: 2,
    time_is_24_hour: 1,
    century: 1,
    time_leading_zero: 0,
    day_leading_zero: 0,
    month_leading_zero: 1,
    country_code: 86,
};

const INVARIANT_DATA: LocaleData = LocaleData {
    name: "",
    lcid: INVARIANT,
    langid: 0x007F,
    language: "Invariant Language (Invariant Country)",
    english_language: "Invariant Language (Invariant Country)",
    abbrev_language: "IVL",
    country: "Invariant Country",
    english_country: "Invariant Country",
    abbrev_country: "IVC",
    iso639: "",
    iso3166: "",
    iso639_2: "",
    iso3166_2: "",
    list_sep: ",",
    decimal: ".",
    thousand: ",",
    grouping: "3;0",
    digits: 2,
    leading_zero: 1,
    neg_number: 1,
    native_digits: "0123456789",
    currency: "¤",
    intl_symbol: "XDR",
    mon_decimal: ".",
    mon_thousand: ",",
    mon_grouping: "3;0",
    currency_digits: 2,
    currency_positive: 0,
    currency_negative: 0,
    eng_currency_name: "Special Drawing Rights",
    native_currency_name: "Special Drawing Rights",
    date_sep: "/",
    time_sep: ":",
    short_date: "MM/dd/yyyy",
    long_date: "dddd, dd MMMM yyyy",
    time_format: "HH:mm:ss",
    short_time: "HH:mm",
    am: "AM",
    pm: "PM",
    day_names: [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ],
    abbrev_day_names: ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"],
    shortest_day_names: ["S", "M", "T", "W", "T", "F", "S"],
    month_names: [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
    abbrev_month_names: [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ],
    year_month: "MMMM yyyy",
    duration: "hh:mm:ss",
    era: "AD",
    first_day: 0,
    first_week: 0,
    measure: 0,
    code_page: 437,
    ansi_code_page: 1252,
    mac_code_page: 10000,
    calendar_type: 1,
    reading_layout: 0,
    digit_substitution: 1,
    paper_size: 1,
    date_order: 0,
    time_is_24_hour: 1,
    century: 1,
    time_leading_zero: 1,
    day_leading_zero: 1,
    month_leading_zero: 1,
    country_code: 0,
};

/// The catalogue. Order is the enumeration order of `EnumSystemLocales*`:
/// the invariant locale first, then the cultures by their English names.
pub(super) const CATALOGUE: [LocaleData; 8] = [
    INVARIANT_DATA,
    EN_US_DATA,
    EN_GB_DATA,
    FR_FR_DATA,
    DE_DE_DATA,
    ES_ES_DATA,
    JA_JP_DATA,
    ZH_CN_DATA,
];

/// The user's and system's locale: en-US, as the runtime has always answered.
pub(super) fn default_locale() -> &'static LocaleData {
    &CATALOGUE[1]
}

/// Resolve a BCP 47 locale name, ignoring ASCII case and accepting `_` for
/// `-`. The invariant name is the empty string. `LOCALE_NAME_USER_DEFAULT`
/// and `LOCALE_NAME_SYSTEM_DEFAULT` resolve to the default locale.
pub(super) fn by_name(name: &str) -> Option<&'static LocaleData> {
    let normalized = name.replace('_', "-");
    if normalized.is_empty() {
        return Some(&CATALOGUE[0]);
    }
    CATALOGUE
        .iter()
        .find(|locale| locale.name.eq_ignore_ascii_case(&normalized))
}

/// Resolve an LCID. `LOCALE_USER_DEFAULT` (0x0400) and
/// `LOCALE_SYSTEM_DEFAULT` (0x0800) resolve to en-US; a neutral language
/// LCID does not resolve because the catalogue models complete cultures.
pub(super) fn by_lcid(lcid: u32) -> Option<&'static LocaleData> {
    match lcid {
        0x0400 | 0x0800 => Some(default_locale()),
        _ => CATALOGUE.iter().find(|locale| locale.lcid == lcid),
    }
}

/// Resolve a language-only or culture name to a culture the catalogue
/// carries, as `ResolveLocaleName` documents: `en` finds en-US, `fr` finds
/// fr-FR, and an unknown name finds nothing.
pub(super) fn resolve_alias(name: &str) -> Option<&'static LocaleData> {
    let normalized = name.replace('_', "-");
    if let Some(exact) = by_name(name) {
        return Some(exact);
    }
    let language = normalized.split('-').next().unwrap_or_default();
    if language.eq_ignore_ascii_case("en") {
        return Some(&CATALOGUE[1]);
    }
    if language.eq_ignore_ascii_case("fr") {
        return Some(&CATALOGUE[3]);
    }
    if language.eq_ignore_ascii_case("de") {
        return Some(&CATALOGUE[4]);
    }
    if language.eq_ignore_ascii_case("es") {
        return Some(&CATALOGUE[5]);
    }
    if language.eq_ignore_ascii_case("ja") {
        return Some(&CATALOGUE[6]);
    }
    if language.eq_ignore_ascii_case("zh") {
        return Some(&CATALOGUE[7]);
    }
    None
}

/// A locale-information value: the documented string, or the documented
/// 32-bit number for the `LOCALE_I*` types that `LOCALE_RETURN_NUMBER`
/// selects.
pub(super) enum InfoValue {
    Text(String),
    Number(u32),
}

impl InfoValue {
    fn text(value: &'static str) -> Self {
        Self::Text(value.to_owned())
    }
}

// LCTYPE values used below, from the public winnls.h.
pub(super) const ILANGUAGE: u32 = 0x0000_0001;
pub(super) const SLANGUAGE: u32 = 0x0000_0002;
pub(super) const SABBREVLANGNAME: u32 = 0x0000_0003;
pub(super) const SNATIVELANGNAME: u32 = 0x0000_0004;
pub(super) const ICOUNTRY: u32 = 0x0000_0005;
pub(super) const SCOUNTRY: u32 = 0x0000_0006;
pub(super) const SABBREVCTRYNAME: u32 = 0x0000_0007;
pub(super) const SNATIVECTRYNAME: u32 = 0x0000_0008;
pub(super) const IDEFAULTLANGUAGE: u32 = 0x0000_0009;
pub(super) const IDEFAULTCOUNTRY: u32 = 0x0000_000A;
pub(super) const IDEFAULTCODEPAGE: u32 = 0x0000_000B;
pub(super) const SLIST: u32 = 0x0000_000C;
pub(super) const IMEASURE: u32 = 0x0000_000D;
pub(super) const SDECIMAL: u32 = 0x0000_000E;
pub(super) const STHOUSAND: u32 = 0x0000_000F;
pub(super) const SGROUPING: u32 = 0x0000_0010;
pub(super) const IDIGITS: u32 = 0x0000_0011;
pub(super) const ILZERO: u32 = 0x0000_0012;
pub(super) const SNATIVEDIGITS: u32 = 0x0000_0013;
pub(super) const SCURRENCY: u32 = 0x0000_0014;
pub(super) const SINTLSYMBOL: u32 = 0x0000_0015;
pub(super) const SMONDECIMALSEP: u32 = 0x0000_0016;
pub(super) const SMONTHOUSANDSEP: u32 = 0x0000_0017;
pub(super) const SMONGROUPING: u32 = 0x0000_0018;
pub(super) const ICURRDIGITS: u32 = 0x0000_0019;
pub(super) const ICURRENCY: u32 = 0x0000_001B;
pub(super) const INEGCURR: u32 = 0x0000_001C;
pub(super) const SDATE: u32 = 0x0000_001D;
pub(super) const STIME: u32 = 0x0000_001E;
pub(super) const SSHORTDATE: u32 = 0x0000_001F;
pub(super) const SLONGDATE: u32 = 0x0000_0020;
pub(super) const IDATE: u32 = 0x0000_0021;
pub(super) const ILDATE: u32 = 0x0000_0022;
pub(super) const ITIME: u32 = 0x0000_0023;
pub(super) const ICENTURY: u32 = 0x0000_0024;
pub(super) const ITLZERO: u32 = 0x0000_0025;
pub(super) const IDAYLZERO: u32 = 0x0000_0026;
pub(super) const IMONLZERO: u32 = 0x0000_0027;
pub(super) const S1159: u32 = 0x0000_0028;
pub(super) const S2359: u32 = 0x0000_0029;
pub(super) const SDAYNAME1: u32 = 0x0000_002A;
pub(super) const SABBREVDAYNAME1: u32 = 0x0000_0031;
pub(super) const SMONTHNAME1: u32 = 0x0000_0038;
pub(super) const SABBREVMONTHNAME1: u32 = 0x0000_0044;
pub(super) const SISO639LANGNAME: u32 = 0x0000_0059;
pub(super) const SISO3166CTRYNAME: u32 = 0x0000_005A;
pub(super) const SNAME: u32 = 0x0000_005C;
pub(super) const SDURATION: u32 = 0x0000_005D;
pub(super) const SKEYBOARDSTOINSTALL: u32 = 0x0000_005E;
pub(super) const SISO639LANGNAME2: u32 = 0x0000_0067;
pub(super) const SISO3166CTRYNAME2: u32 = 0x0000_0068;
pub(super) const IREADINGLAYOUT: u32 = 0x0000_0070;
pub(super) const SENGLANGUAGE: u32 = 0x0000_1001;
pub(super) const SENGCOUNTRY: u32 = 0x0000_1002;
pub(super) const STIMEFORMAT: u32 = 0x0000_1003;
pub(super) const IDEFAULTANSICODEPAGE: u32 = 0x0000_1004;
pub(super) const IDEFAULTMACCODEPAGE: u32 = 0x0000_1011;
pub(super) const SYEARMONTH: u32 = 0x0000_1006;
pub(super) const SENGCURRNAME: u32 = 0x0000_1007;
pub(super) const SNATIVECURRNAME: u32 = 0x0000_1008;
pub(super) const ICALENDARTYPE: u32 = 0x0000_1009;
pub(super) const IPAPERSIZE: u32 = 0x0000_100A;
pub(super) const IFIRSTDAYOFWEEK: u32 = 0x0000_100C;
pub(super) const IFIRSTWEEKOFYEAR: u32 = 0x0000_100D;
pub(super) const INEGNUMBER: u32 = 0x0000_1010;
pub(super) const IDIGITSUBSTITUTION: u32 = 0x0000_1014;
pub(super) const SERASTRING: u32 = 0x0000_1017;

/// Resolve one LCTYPE for a locale. The modifier bits (`LOCALE_RETURN_NUMBER`
/// and `LOCALE_NOUSEROVERRIDE`) are removed by the caller; this function sees
/// the bare type.
pub(super) fn info(locale: &LocaleData, kind: u32) -> Option<InfoValue> {
    let text = |value: &'static str| Some(InfoValue::text(value));
    let number = |value: u32| Some(InfoValue::Number(value));
    match kind {
        ILANGUAGE => Some(InfoValue::Text(format!("{:04x}", locale.langid))),
        SLANGUAGE | SNATIVELANGNAME => text(locale.language),
        SABBREVLANGNAME => text(locale.abbrev_language),
        ICOUNTRY => number(locale.country_code),
        SCOUNTRY | SNATIVECTRYNAME => text(locale.country),
        SABBREVCTRYNAME => text(locale.abbrev_country),
        IDEFAULTLANGUAGE => number(locale.langid),
        IDEFAULTCOUNTRY => number(locale.country_code),
        IDEFAULTCODEPAGE => number(locale.code_page),
        SLIST => text(locale.list_sep),
        IMEASURE => number(locale.measure),
        SDECIMAL => text(locale.decimal),
        STHOUSAND => text(locale.thousand),
        SGROUPING => text(locale.grouping),
        IDIGITS => number(locale.digits),
        ILZERO => number(locale.leading_zero),
        SNATIVEDIGITS => text(locale.native_digits),
        SCURRENCY => text(locale.currency),
        SINTLSYMBOL => text(locale.intl_symbol),
        SMONDECIMALSEP => text(locale.mon_decimal),
        SMONTHOUSANDSEP => text(locale.mon_thousand),
        SMONGROUPING => text(locale.mon_grouping),
        ICURRDIGITS => number(locale.currency_digits),
        ICURRENCY => number(locale.currency_positive),
        INEGCURR => number(locale.currency_negative),
        SDATE => text(locale.date_sep),
        STIME => text(locale.time_sep),
        SSHORTDATE => text(locale.short_date),
        SLONGDATE => text(locale.long_date),
        STIMEFORMAT => text(locale.time_format),
        IDATE => number(locale.date_order),
        ILDATE => number(locale.date_order),
        ITIME => number(locale.time_is_24_hour),
        ICENTURY => number(locale.century),
        ITLZERO => number(locale.time_leading_zero),
        IDAYLZERO => number(locale.day_leading_zero),
        IMONLZERO => number(locale.month_leading_zero),
        S1159 => text(locale.am),
        S2359 => text(locale.pm),
        SDAYNAME1..=0x30 => Some(InfoValue::text(
            locale.day_names[(kind - SDAYNAME1) as usize],
        )),
        SABBREVDAYNAME1..=0x37 => Some(InfoValue::text(
            locale.abbrev_day_names[(kind - SABBREVDAYNAME1) as usize],
        )),
        SMONTHNAME1..=0x43 => Some(InfoValue::text(
            locale.month_names[(kind - SMONTHNAME1) as usize],
        )),
        SABBREVMONTHNAME1..=0x4F => Some(InfoValue::text(
            locale.abbrev_month_names[(kind - SABBREVMONTHNAME1) as usize],
        )),
        SISO639LANGNAME => text(locale.iso639),
        SISO3166CTRYNAME => text(locale.iso3166),
        SNAME => text(locale.name),
        SDURATION => text(locale.duration),
        SKEYBOARDSTOINSTALL => text("00000409"),
        SISO639LANGNAME2 => text(locale.iso639_2),
        SISO3166CTRYNAME2 => text(locale.iso3166_2),
        IREADINGLAYOUT => number(locale.reading_layout),
        SENGLANGUAGE => text(locale.english_language),
        SENGCOUNTRY => text(locale.english_country),
        IDEFAULTANSICODEPAGE => number(locale.ansi_code_page),
        IDEFAULTMACCODEPAGE => number(locale.mac_code_page),
        SYEARMONTH => text(locale.year_month),
        SENGCURRNAME => text(locale.eng_currency_name),
        SNATIVECURRNAME => text(locale.native_currency_name),
        ICALENDARTYPE => number(locale.calendar_type),
        IPAPERSIZE => number(locale.paper_size),
        IFIRSTDAYOFWEEK => number(locale.first_day),
        IFIRSTWEEKOFYEAR => number(locale.first_week),
        INEGNUMBER => number(locale.neg_number),
        IDIGITSUBSTITUTION => number(locale.digit_substitution),
        SERASTRING => text(locale.era),
        _ => None,
    }
}
