// SPDX-License-Identifier: GPL-3.0-or-later

//! Geolocation identifiers and the code-page information tables.
//!
//! The geolocation catalogue is a representative, public set of nation IDs
//! (the documented `GEOID` values) with their ISO 3166 codes, RFC 1766
//! language tags, currency and timezone membership. It is not the Windows
//! GeoID database; an unknown ID is refused.
//!
//! `GetCPInfo`/`GetCPInfoEx` describe the pages [`super::super::codepages`]
//! already converts. Every page here has single-byte or UTF-8 structure, so
//! the lead-byte table is empty and the default character is `?`.

/// One nation in the catalogue.
pub(crate) struct GeoEntry {
    pub id: u32,
    pub iso2: &'static str,
    pub iso3: &'static str,
    pub rfc1766: &'static str,
    pub lcid: u32,
    pub friendly: &'static str,
    pub official: &'static str,
    pub nation_code: u32,
    pub un_number: u32,
    pub timezones: &'static str,
    pub languages: &'static str,
    pub currency_code: &'static str,
    pub currency_symbol: &'static str,
    pub dialing_code: &'static str,
    pub parent: u32,
}

impl GeoEntry {
    pub(crate) fn info(&self, kind: u32) -> Option<GeoValue> {
        let text = |value: &str| Some(GeoValue::Text(value.to_owned()));
        let number = |value: u32| Some(GeoValue::Number(value));
        match kind {
            1 => text(&self.nation_code.to_string()),
            2 | 3 => None, // latitude/longitude are not modelled
            4 => text(self.iso2),
            5 => text(self.iso3),
            6 => text(self.rfc1766),
            7 => number(self.lcid),
            8 => text(self.friendly),
            9 => text(self.official),
            10 => text(self.timezones),
            11 => text(self.languages),
            12 => text(&self.un_number.to_string()),
            13 => number(self.parent),
            14 => text(self.dialing_code),
            15 => text(self.currency_code),
            16 => text(self.currency_symbol),
            17 => text(self.friendly),
            18 => number(self.id),
            _ => None,
        }
    }
}

pub(crate) enum GeoValue {
    Text(String),
    Number(u32),
}

pub(crate) const GEOS: [GeoEntry; 7] = [
    GeoEntry {
        id: 244,
        iso2: "US",
        iso3: "USA",
        rfc1766: "en-US",
        lcid: 0x0409,
        friendly: "United States",
        official: "United States",
        nation_code: 1,
        un_number: 840,
        timezones: "Pacific Standard Time Central Standard Time Eastern Standard Time",
        languages: "en-US",
        currency_code: "USD",
        currency_symbol: "$",
        dialing_code: "1",
        parent: 0,
    },
    GeoEntry {
        id: 826,
        iso2: "GB",
        iso3: "GBR",
        rfc1766: "en-GB",
        lcid: 0x0809,
        friendly: "United Kingdom",
        official: "United Kingdom of Great Britain and Northern Ireland",
        nation_code: 44,
        un_number: 826,
        timezones: "GMT Standard Time",
        languages: "en-GB",
        currency_code: "GBP",
        currency_symbol: "£",
        dialing_code: "44",
        parent: 0,
    },
    GeoEntry {
        id: 250,
        iso2: "FR",
        iso3: "FRA",
        rfc1766: "fr-FR",
        lcid: 0x040C,
        friendly: "France",
        official: "French Republic",
        nation_code: 33,
        un_number: 250,
        timezones: "Romance Standard Time",
        languages: "fr-FR",
        currency_code: "EUR",
        currency_symbol: "€",
        dialing_code: "33",
        parent: 0,
    },
    GeoEntry {
        id: 276,
        iso2: "DE",
        iso3: "DEU",
        rfc1766: "de-DE",
        lcid: 0x0407,
        friendly: "Germany",
        official: "Federal Republic of Germany",
        nation_code: 49,
        un_number: 276,
        timezones: "Central Europe Standard Time",
        languages: "de-DE",
        currency_code: "EUR",
        currency_symbol: "€",
        dialing_code: "49",
        parent: 0,
    },
    GeoEntry {
        id: 724,
        iso2: "ES",
        iso3: "ESP",
        rfc1766: "es-ES",
        lcid: 0x0C0A,
        friendly: "Spain",
        official: "Kingdom of Spain",
        nation_code: 34,
        un_number: 724,
        timezones: "Romance Standard Time",
        languages: "es-ES",
        currency_code: "EUR",
        currency_symbol: "€",
        dialing_code: "34",
        parent: 0,
    },
    GeoEntry {
        id: 392,
        iso2: "JP",
        iso3: "JPN",
        rfc1766: "ja-JP",
        lcid: 0x0411,
        friendly: "Japan",
        official: "Japan",
        nation_code: 81,
        un_number: 392,
        timezones: "Tokyo Standard Time",
        languages: "ja-JP",
        currency_code: "JPY",
        currency_symbol: "¥",
        dialing_code: "81",
        parent: 0,
    },
    GeoEntry {
        id: 156,
        iso2: "CN",
        iso3: "CHN",
        rfc1766: "zh-CN",
        lcid: 0x0804,
        friendly: "China",
        official: "People's Republic of China",
        nation_code: 86,
        un_number: 156,
        timezones: "China Standard Time",
        languages: "zh-CN",
        currency_code: "CNY",
        currency_symbol: "¥",
        dialing_code: "86",
        parent: 0,
    },
];

pub(crate) fn geo_by_id(id: u32) -> Option<&'static GeoEntry> {
    GEOS.iter().find(|entry| entry.id == id)
}

pub(crate) fn geo_by_iso2(code: &str) -> Option<&'static GeoEntry> {
    GEOS.iter()
        .find(|entry| entry.iso2.eq_ignore_ascii_case(code))
}

/// The code pages `EnumSystemCodePages*` reports, in numeric order.
pub(crate) const CODE_PAGES: [u32; 22] = [
    437, 1250, 1251, 1252, 1253, 1254, 1255, 1256, 1257, 1258, 20127, 28591, 28592, 28593, 28594,
    28595, 28596, 28597, 28598, 28599, 28603, 28605,
];

/// The display name of a served code page, or `None` for an unknown one.
pub(crate) fn codepage_name(number: u32) -> Option<&'static str> {
    match number {
        437 => Some("IBM437"),
        1250 => Some("windows-1250"),
        1251 => Some("windows-1251"),
        1252 => Some("windows-1252"),
        1253 => Some("windows-1253"),
        1254 => Some("windows-1254"),
        1255 => Some("windows-1255"),
        1256 => Some("windows-1256"),
        1257 => Some("windows-1257"),
        1258 => Some("windows-1258"),
        20127 => Some("US-ASCII"),
        28591 => Some("iso-8859-1"),
        28592 => Some("iso-8859-2"),
        28593 => Some("iso-8859-3"),
        28594 => Some("iso-8859-4"),
        28595 => Some("iso-8859-5"),
        28596 => Some("iso-8859-6"),
        28597 => Some("iso-8859-7"),
        28598 => Some("iso-8859-8"),
        28599 => Some("iso-8859-9"),
        28603 => Some("iso-8859-13"),
        28605 => Some("iso-8859-15"),
        65001 => Some("UTF-8"),
        _ => None,
    }
}

pub(crate) fn codepage_widest(number: u32) -> u32 {
    if number == 65001 { 4 } else { 1 }
}
