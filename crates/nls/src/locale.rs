// SPDX-License-Identifier: GPL-3.0-or-later
//! Synthetic Gregorian regional profiles, using public LCID assignments
//! (https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-lcid/).
//! Names and conventions are authored regional examples; exact Windows NLS
//! version-dependent strings and user overrides are outside this catalogue.
#[derive(Clone, Copy, Debug)]
pub struct Locale {
    pub name: &'static str,
    pub lcid: u32,
    pub display_name: &'static str,
    pub language: &'static str,
    pub country: &'static str,
    pub language_native: &'static str,
    pub country_native: &'static str,
    pub abbreviation: &'static str,
    pub iso3_language: &'static str,
    pub iso3_country: &'static str,
    pub codepage: u32,
    pub days: &'static str,
    pub short_days: &'static str,
    pub months: &'static str,
    pub short_months: &'static str,
    pub decimal: &'static str,
    pub thousand: &'static str,
    pub currency: &'static str,
    pub currency_iso: &'static str,
    pub grouping: u32,
    pub number_digits: u32,
    pub negative_number: u32,
    pub currency_digits: u32,
    pub positive_currency: u32,
    pub negative_currency: u32,
    pub first_day: u32,
    pub short_date: &'static str,
    pub long_date: &'static str,
    pub am: &'static str,
    pub pm: &'static str,
    pub time_format: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocaleValue {
    Text(&'static str),
    Number(u32),
}

macro_rules! profile {
    ($name:literal,$id:expr,$language:literal,$country:literal,$native:literal,$cnative:literal,$abbr:literal,$lang3:literal,$ctry3:literal,$cp:expr,$words:ident,$decimal:literal,$thousands:literal,$symbol:literal,$iso:literal,$digits:expr,$pos:expr,$neg:expr,$first:expr,$date:literal,$long:literal,$time:literal) => {
        Locale {
            name: $name,
            lcid: $id,
            display_name: concat!($language, " (", $country, ")"),
            language: $language,
            country: $country,
            language_native: $native,
            country_native: $cnative,
            abbreviation: $abbr,
            iso3_language: $lang3,
            iso3_country: $ctry3,
            codepage: $cp,
            days: $words.0,
            short_days: $words.1,
            months: $words.2,
            short_months: $words.3,
            decimal: $decimal,
            thousand: $thousands,
            currency: $symbol,
            currency_iso: $iso,
            grouping: 3,
            number_digits: 2,
            negative_number: 1,
            currency_digits: $digits,
            positive_currency: $pos,
            negative_currency: $neg,
            first_day: $first,
            short_date: $date,
            long_date: $long,
            time_format: $time,
            am: $words.4,
            pm: $words.5,
        }
    };
}
// Monday first, January first, as LOCALE_SDAYNAME1 / LOCALE_SMONTHNAME1.
const EN: (&str, &str, &str, &str, &str, &str) = (
    "Monday|Tuesday|Wednesday|Thursday|Friday|Saturday|Sunday",
    "Mon|Tue|Wed|Thu|Fri|Sat|Sun",
    "January|February|March|April|May|June|July|August|September|October|November|December",
    "Jan|Feb|Mar|Apr|May|Jun|Jul|Aug|Sep|Oct|Nov|Dec",
    "AM",
    "PM",
);
const FR: (&str, &str, &str, &str, &str, &str) = (
    "lundi|mardi|mercredi|jeudi|vendredi|samedi|dimanche",
    "lun.|mar.|mer.|jeu.|ven.|sam.|dim.",
    "janvier|février|mars|avril|mai|juin|juillet|août|septembre|octobre|novembre|décembre",
    "janv.|févr.|mars|avr.|mai|juin|juil.|août|sept.|oct.|nov.|déc.",
    "AM",
    "PM",
);
const DE: (&str, &str, &str, &str, &str, &str) = (
    "Montag|Dienstag|Mittwoch|Donnerstag|Freitag|Samstag|Sonntag",
    "Mo|Di|Mi|Do|Fr|Sa|So",
    "Januar|Februar|März|April|Mai|Juni|Juli|August|September|Oktober|November|Dezember",
    "Jan|Feb|Mär|Apr|Mai|Jun|Jul|Aug|Sep|Okt|Nov|Dez",
    "AM",
    "PM",
);
const ES: (&str, &str, &str, &str, &str, &str) = (
    "lunes|martes|miércoles|jueves|viernes|sábado|domingo",
    "lun|mar|mié|jue|vie|sáb|dom",
    "enero|febrero|marzo|abril|mayo|junio|julio|agosto|septiembre|octubre|noviembre|diciembre",
    "ene|feb|mar|abr|may|jun|jul|ago|sep|oct|nov|dic",
    "AM",
    "PM",
);
const IT: (&str, &str, &str, &str, &str, &str) = (
    "lunedì|martedì|mercoledì|giovedì|venerdì|sabato|domenica",
    "lun|mar|mer|gio|ven|sab|dom",
    "gennaio|febbraio|marzo|aprile|maggio|giugno|luglio|agosto|settembre|ottobre|novembre|dicembre",
    "gen|feb|mar|apr|mag|giu|lug|ago|set|ott|nov|dic",
    "AM",
    "PM",
);
const PT: (&str, &str, &str, &str, &str, &str) = (
    "segunda-feira|terça-feira|quarta-feira|quinta-feira|sexta-feira|sábado|domingo",
    "seg|ter|qua|qui|sex|sáb|dom",
    "janeiro|fevereiro|março|abril|maio|junho|julho|agosto|setembro|outubro|novembro|dezembro",
    "jan|fev|mar|abr|mai|jun|jul|ago|set|out|nov|dez",
    "AM",
    "PM",
);
const NL: (&str, &str, &str, &str, &str, &str) = (
    "maandag|dinsdag|woensdag|donderdag|vrijdag|zaterdag|zondag",
    "ma|di|wo|do|vr|za|zo",
    "januari|februari|maart|april|mei|juni|juli|augustus|september|oktober|november|december",
    "jan|feb|mrt|apr|mei|jun|jul|aug|sep|okt|nov|dec",
    "AM",
    "PM",
);
const PL: (&str, &str, &str, &str, &str, &str) = (
    "poniedziałek|wtorek|środa|czwartek|piątek|sobota|niedziela",
    "pon|wt|śr|czw|pt|sob|niedz",
    "styczeń|luty|marzec|kwiecień|maj|czerwiec|lipiec|sierpień|wrzesień|październik|listopad|grudzień",
    "sty|lut|mar|kwi|maj|cze|lip|sie|wrz|paź|lis|gru",
    "AM",
    "PM",
);
const RU: (&str, &str, &str, &str, &str, &str) = (
    "понедельник|вторник|среда|четверг|пятница|суббота|воскресенье",
    "пн|вт|ср|чт|пт|сб|вс",
    "январь|февраль|март|апрель|май|июнь|июль|август|сентябрь|октябрь|ноябрь|декабрь",
    "янв|фев|мар|апр|май|июн|июл|авг|сен|окт|ноя|дек",
    "AM",
    "PM",
);
const UK: (&str, &str, &str, &str, &str, &str) = (
    "понеділок|вівторок|середа|четвер|п’ятниця|субота|неділя",
    "пн|вт|ср|чт|пт|сб|нд",
    "січень|лютий|березень|квітень|травень|червень|липень|серпень|вересень|жовтень|листопад|грудень",
    "січ|лют|бер|кві|тра|чер|лип|сер|вер|жов|лис|гру",
    "AM",
    "PM",
);
const TR: (&str, &str, &str, &str, &str, &str) = (
    "Pazartesi|Salı|Çarşamba|Perşembe|Cuma|Cumartesi|Pazar",
    "Pzt|Sal|Çar|Per|Cum|Cmt|Paz",
    "Ocak|Şubat|Mart|Nisan|Mayıs|Haziran|Temmuz|Ağustos|Eylül|Ekim|Kasım|Aralık",
    "Oca|Şub|Mar|Nis|May|Haz|Tem|Ağu|Eyl|Eki|Kas|Ara",
    "AM",
    "PM",
);
const JA: (&str, &str, &str, &str, &str, &str) = (
    "月曜日|火曜日|水曜日|木曜日|金曜日|土曜日|日曜日",
    "月|火|水|木|金|土|日",
    "1月|2月|3月|4月|5月|6月|7月|8月|9月|10月|11月|12月",
    "1月|2月|3月|4月|5月|6月|7月|8月|9月|10月|11月|12月",
    "午前",
    "午後",
);
const KO: (&str, &str, &str, &str, &str, &str) = (
    "월요일|화요일|수요일|목요일|금요일|토요일|일요일",
    "월|화|수|목|금|토|일",
    "1월|2월|3월|4월|5월|6월|7월|8월|9월|10월|11월|12월",
    "1월|2월|3월|4월|5월|6월|7월|8월|9월|10월|11월|12월",
    "오전",
    "오후",
);
const ZH: (&str, &str, &str, &str, &str, &str) = (
    "星期一|星期二|星期三|星期四|星期五|星期六|星期日",
    "周一|周二|周三|周四|周五|周六|周日",
    "一月|二月|三月|四月|五月|六月|七月|八月|九月|十月|十一月|十二月",
    "1月|2月|3月|4月|5月|6月|7月|8月|9月|10月|11月|12月",
    "上午",
    "下午",
);
const AR: (&str, &str, &str, &str, &str, &str) = (
    "الاثنين|الثلاثاء|الأربعاء|الخميس|الجمعة|السبت|الأحد",
    "اثن|ثلا|أرب|خمي|جمع|سبت|أحد",
    "يناير|فبراير|مارس|أبريل|مايو|يونيو|يوليو|أغسطس|سبتمبر|أكتوبر|نوفمبر|ديسمبر",
    "يناير|فبراير|مارس|أبريل|مايو|يونيو|يوليو|أغسطس|سبتمبر|أكتوبر|نوفمبر|ديسمبر",
    "ص",
    "م",
);
const HE: (&str, &str, &str, &str, &str, &str) = (
    "יום שני|יום שלישי|יום רביעי|יום חמישי|יום שישי|יום שבת|יום ראשון",
    "ב׳|ג׳|ד׳|ה׳|ו׳|ש׳|א׳",
    "ינואר|פברואר|מרץ|אפריל|מאי|יוני|יולי|אוגוסט|ספטמבר|אוקטובר|נובמבר|דצמבר",
    "ינו׳|פבר׳|מרץ|אפר׳|מאי|יוני|יולי|אוג׳|ספט׳|אוק׳|נוב׳|דצמ׳",
    "AM",
    "PM",
);
const SV: (&str, &str, &str, &str, &str, &str) = (
    "måndag|tisdag|onsdag|torsdag|fredag|lördag|söndag",
    "mån|tis|ons|tors|fre|lör|sön",
    "januari|februari|mars|april|maj|juni|juli|augusti|september|oktober|november|december",
    "jan|feb|mar|apr|maj|jun|jul|aug|sep|okt|nov|dec",
    "AM",
    "PM",
);
const DA: (&str, &str, &str, &str, &str, &str) = (
    "mandag|tirsdag|onsdag|torsdag|fredag|lørdag|søndag",
    "man|tir|ons|tor|fre|lør|søn",
    "januar|februar|marts|april|maj|juni|juli|august|september|oktober|november|december",
    "jan|feb|mar|apr|maj|jun|jul|aug|sep|okt|nov|dec",
    "AM",
    "PM",
);
const NB: (&str, &str, &str, &str, &str, &str) = (
    "mandag|tirsdag|onsdag|torsdag|fredag|lørdag|søndag",
    "man|tir|ons|tor|fre|lør|søn",
    "januar|februar|mars|april|mai|juni|juli|august|september|oktober|november|desember",
    "jan|feb|mar|apr|mai|jun|jul|aug|sep|okt|nov|des",
    "AM",
    "PM",
);
const FI: (&str, &str, &str, &str, &str, &str) = (
    "maanantai|tiistai|keskiviikko|torstai|perjantai|lauantai|sunnuntai",
    "ma|ti|ke|to|pe|la|su",
    "tammikuu|helmikuu|maaliskuu|huhtikuu|toukokuu|kesäkuu|heinäkuu|elokuu|syyskuu|lokakuu|marraskuu|joulukuu",
    "tammi|helmi|maalis|huhti|touko|kesä|heinä|elo|syys|loka|marras|joulu",
    "AM",
    "PM",
);
const EL: (&str, &str, &str, &str, &str, &str) = (
    "Δευτέρα|Τρίτη|Τετάρτη|Πέμπτη|Παρασκευή|Σάββατο|Κυριακή",
    "Δευ|Τρι|Τετ|Πεμ|Παρ|Σαβ|Κυρ",
    "Ιανουάριος|Φεβρουάριος|Μάρτιος|Απρίλιος|Μάιος|Ιούνιος|Ιούλιος|Αύγουστος|Σεπτέμβριος|Οκτώβριος|Νοέμβριος|Δεκέμβριος",
    "Ιαν|Φεβ|Μαρ|Απρ|Μαϊ|Ιουν|Ιουλ|Αυγ|Σεπ|Οκτ|Νοε|Δεκ",
    "AM",
    "PM",
);

pub static LOCALES: &[Locale] = &[
    profile!(
        "",
        0x007f,
        "Invariant Language",
        "Invariant Country",
        "Invariant Language",
        "Invariant Country",
        "IVL",
        "ivl",
        "IVC",
        1252,
        EN,
        ".",
        ",",
        "¤",
        "XDR",
        2,
        0,
        0,
        0,
        "MM/dd/yyyy",
        "dddd, dd MMMM yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "en-US",
        0x0409,
        "English",
        "United States",
        "English",
        "United States",
        "ENU",
        "eng",
        "USA",
        1252,
        EN,
        ".",
        ",",
        "$",
        "USD",
        2,
        0,
        0,
        6,
        "M/d/yyyy",
        "dddd, MMMM d, yyyy",
        "h:mm:ss tt"
    ),
    profile!(
        "en-GB",
        0x0809,
        "English",
        "United Kingdom",
        "English",
        "United Kingdom",
        "ENG",
        "eng",
        "GBR",
        1252,
        EN,
        ".",
        ",",
        "£",
        "GBP",
        2,
        0,
        1,
        0,
        "dd/MM/yyyy",
        "dddd, d MMMM yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "fr-FR",
        0x040c,
        "French",
        "France",
        "français",
        "France",
        "FRA",
        "fra",
        "FRA",
        1252,
        FR,
        ",",
        "\u{202f}",
        "€",
        "EUR",
        2,
        3,
        8,
        0,
        "dd/MM/yyyy",
        "dddd d MMMM yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "fr-CA",
        0x0c0c,
        "French",
        "Canada",
        "français",
        "Canada",
        "FRC",
        "fra",
        "CAN",
        1252,
        FR,
        ",",
        "\u{a0}",
        "$",
        "CAD",
        2,
        3,
        8,
        6,
        "yyyy-MM-dd",
        "d MMMM yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "de-DE",
        0x0407,
        "German",
        "Germany",
        "Deutsch",
        "Deutschland",
        "DEU",
        "deu",
        "DEU",
        1252,
        DE,
        ",",
        ".",
        "€",
        "EUR",
        2,
        3,
        8,
        0,
        "dd.MM.yyyy",
        "dddd, d. MMMM yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "es-ES",
        0x0c0a,
        "Spanish",
        "Spain",
        "español",
        "España",
        "ESN",
        "spa",
        "ESP",
        1252,
        ES,
        ",",
        ".",
        "€",
        "EUR",
        2,
        3,
        8,
        0,
        "dd/MM/yyyy",
        "dddd, d 'de' MMMM 'de' yyyy",
        "H:mm:ss"
    ),
    profile!(
        "es-MX",
        0x080a,
        "Spanish",
        "Mexico",
        "español",
        "México",
        "ESM",
        "spa",
        "MEX",
        1252,
        ES,
        ".",
        ",",
        "$",
        "MXN",
        2,
        0,
        1,
        6,
        "dd/MM/yyyy",
        "dddd, d 'de' MMMM 'de' yyyy",
        "h:mm:ss tt"
    ),
    profile!(
        "it-IT",
        0x0410,
        "Italian",
        "Italy",
        "italiano",
        "Italia",
        "ITA",
        "ita",
        "ITA",
        1252,
        IT,
        ",",
        ".",
        "€",
        "EUR",
        2,
        3,
        8,
        0,
        "dd/MM/yyyy",
        "dddd d MMMM yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "pt-BR",
        0x0416,
        "Portuguese",
        "Brazil",
        "português",
        "Brasil",
        "PTB",
        "por",
        "BRA",
        1252,
        PT,
        ",",
        ".",
        "R$",
        "BRL",
        2,
        2,
        9,
        6,
        "dd/MM/yyyy",
        "dddd, d 'de' MMMM 'de' yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "pt-PT",
        0x0816,
        "Portuguese",
        "Portugal",
        "português",
        "Portugal",
        "PTG",
        "por",
        "PRT",
        1252,
        PT,
        ",",
        "\u{a0}",
        "€",
        "EUR",
        2,
        3,
        8,
        0,
        "dd/MM/yyyy",
        "dddd, d 'de' MMMM 'de' yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "nl-NL",
        0x0413,
        "Dutch",
        "Netherlands",
        "Nederlands",
        "Nederland",
        "NLD",
        "nld",
        "NLD",
        1252,
        NL,
        ",",
        ".",
        "€",
        "EUR",
        2,
        2,
        12,
        0,
        "d-M-yyyy",
        "dddd d MMMM yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "pl-PL",
        0x0415,
        "Polish",
        "Poland",
        "polski",
        "Polska",
        "PLK",
        "pol",
        "POL",
        1250,
        PL,
        ",",
        "\u{a0}",
        "zł",
        "PLN",
        2,
        3,
        8,
        0,
        "dd.MM.yyyy",
        "dddd, d MMMM yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "ru-RU",
        0x0419,
        "Russian",
        "Russia",
        "русский",
        "Россия",
        "RUS",
        "rus",
        "RUS",
        1251,
        RU,
        ",",
        "\u{a0}",
        "₽",
        "RUB",
        2,
        3,
        8,
        0,
        "dd.MM.yyyy",
        "d MMMM yyyy",
        "H:mm:ss"
    ),
    profile!(
        "uk-UA",
        0x0422,
        "Ukrainian",
        "Ukraine",
        "українська",
        "Україна",
        "UKR",
        "ukr",
        "UKR",
        1251,
        UK,
        ",",
        "\u{a0}",
        "₴",
        "UAH",
        2,
        3,
        8,
        0,
        "dd.MM.yyyy",
        "d MMMM yyyy",
        "H:mm:ss"
    ),
    profile!(
        "tr-TR",
        0x041f,
        "Turkish",
        "Türkiye",
        "Türkçe",
        "Türkiye",
        "TRK",
        "tur",
        "TUR",
        1254,
        TR,
        ",",
        ".",
        "₺",
        "TRY",
        2,
        0,
        1,
        0,
        "d.MM.yyyy",
        "d MMMM yyyy dddd",
        "HH:mm:ss"
    ),
    profile!(
        "ja-JP",
        0x0411,
        "Japanese",
        "Japan",
        "日本語",
        "日本",
        "JPN",
        "jpn",
        "JPN",
        932,
        JA,
        ".",
        ",",
        "¥",
        "JPY",
        0,
        0,
        1,
        6,
        "yyyy/MM/dd",
        "yyyy年M月d日",
        "H:mm:ss"
    ),
    profile!(
        "ko-KR",
        0x0412,
        "Korean",
        "Korea",
        "한국어",
        "대한민국",
        "KOR",
        "kor",
        "KOR",
        949,
        KO,
        ".",
        ",",
        "₩",
        "KRW",
        0,
        0,
        1,
        6,
        "yyyy-MM-dd",
        "yyyy년 M월 d일 dddd",
        "tt h:mm:ss"
    ),
    profile!(
        "zh-CN",
        0x0804,
        "Chinese",
        "China",
        "中文",
        "中国",
        "CHS",
        "zho",
        "CHN",
        936,
        ZH,
        ".",
        ",",
        "¥",
        "CNY",
        2,
        0,
        1,
        0,
        "yyyy/M/d",
        "yyyy年M月d日",
        "H:mm:ss"
    ),
    profile!(
        "zh-TW",
        0x0404,
        "Chinese",
        "Taiwan",
        "中文",
        "台灣",
        "CHT",
        "zho",
        "TWN",
        950,
        ZH,
        ".",
        ",",
        "NT$",
        "TWD",
        2,
        0,
        1,
        6,
        "yyyy/M/d",
        "yyyy年M月d日",
        "tt hh:mm:ss"
    ),
    profile!(
        "ar-SA",
        0x0401,
        "Arabic",
        "Saudi Arabia",
        "العربية",
        "المملكة العربية السعودية",
        "ARA",
        "ara",
        "SAU",
        1256,
        AR,
        "٫",
        "٬",
        "ر.س.",
        "SAR",
        2,
        3,
        8,
        6,
        "dd/MM/yyyy",
        "dddd، d MMMM yyyy",
        "hh:mm:ss tt"
    ),
    profile!(
        "he-IL",
        0x040d,
        "Hebrew",
        "Israel",
        "עברית",
        "ישראל",
        "HEB",
        "heb",
        "ISR",
        1255,
        HE,
        ".",
        ",",
        "₪",
        "ILS",
        2,
        2,
        9,
        6,
        "dd/MM/yyyy",
        "dddd, d MMMM yyyy",
        "H:mm:ss"
    ),
    profile!(
        "sv-SE",
        0x041d,
        "Swedish",
        "Sweden",
        "svenska",
        "Sverige",
        "SVE",
        "swe",
        "SWE",
        1252,
        SV,
        ",",
        "\u{a0}",
        "kr",
        "SEK",
        2,
        3,
        8,
        0,
        "yyyy-MM-dd",
        "'den' d MMMM yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "da-DK",
        0x0406,
        "Danish",
        "Denmark",
        "dansk",
        "Danmark",
        "DAN",
        "dan",
        "DNK",
        1252,
        DA,
        ",",
        ".",
        "kr.",
        "DKK",
        2,
        2,
        12,
        0,
        "dd-MM-yyyy",
        "d. MMMM yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "nb-NO",
        0x0414,
        "Norwegian",
        "Norway",
        "norsk bokmål",
        "Norge",
        "NOR",
        "nob",
        "NOR",
        1252,
        NB,
        ",",
        "\u{a0}",
        "kr",
        "NOK",
        2,
        2,
        12,
        0,
        "dd.MM.yyyy",
        "dddd d. MMMM yyyy",
        "HH:mm:ss"
    ),
    profile!(
        "fi-FI",
        0x040b,
        "Finnish",
        "Finland",
        "suomi",
        "Suomi",
        "FIN",
        "fin",
        "FIN",
        1252,
        FI,
        ",",
        "\u{a0}",
        "€",
        "EUR",
        2,
        3,
        8,
        0,
        "d.M.yyyy",
        "d. MMMM yyyy",
        "H:mm:ss"
    ),
    profile!(
        "el-GR",
        0x0408,
        "Greek",
        "Greece",
        "Ελληνικά",
        "Ελλάδα",
        "ELL",
        "ell",
        "GRC",
        1253,
        EL,
        ",",
        ".",
        "€",
        "EUR",
        2,
        3,
        8,
        0,
        "d/M/yyyy",
        "dddd, d MMMM yyyy",
        "h:mm:ss tt"
    ),
];

pub fn by_name(name: &str) -> Option<&'static Locale> {
    if name.eq_ignore_ascii_case("!x-sys-default-locale") {
        return by_lcid(0x0409);
    }
    let normalized = name.replace('_', "-");
    if normalized.eq_ignore_ascii_case("zh-Hans") {
        return by_lcid(0x0804);
    }
    if normalized.eq_ignore_ascii_case("zh-Hant") {
        return by_lcid(0x0404);
    }
    LOCALES
        .iter()
        .find(|locale| locale.name.eq_ignore_ascii_case(&normalized))
        .or_else(|| {
            LOCALES.iter().find(|locale| {
                locale
                    .name
                    .split_once('-')
                    .is_some_and(|(lang, _)| lang.eq_ignore_ascii_case(&normalized))
            })
        })
}

pub fn resolve_name(name: &str) -> Option<&'static str> {
    by_name(name).map(|loc| loc.name)
}

pub fn name_to_lcid(name: &str, allow_neutral: bool) -> Option<u32> {
    let locale = by_name(name)?;
    if name.eq_ignore_ascii_case(locale.name)
        || name.contains('_')
        || !allow_neutral
        || name.starts_with('!')
    {
        Some(locale.lcid)
    } else if name.eq_ignore_ascii_case("zh-Hant") {
        Some(0x7c04)
    } else if name.eq_ignore_ascii_case("nb") {
        Some(0x7c14)
    } else {
        Some(locale.lcid & 0x3ff)
    }
}

pub fn lcid_to_name(lcid: u32, allow_neutral: bool) -> Option<&'static str> {
    let locale = by_lcid(lcid)?;
    if allow_neutral && lcid != 0x7f {
        match lcid {
            0x0004 => return Some("zh-Hans"),
            0x7c04 => return Some("zh-Hant"),
            0x7c14 => return Some("nb"),
            1..=0x3ff => return locale.name.split_once('-').map(|(lang, _)| lang),
            _ => {}
        }
    }
    Some(locale.name)
}

pub fn by_lcid(lcid: u32) -> Option<&'static Locale> {
    match lcid {
        0x0400 | 0x0800 | 0x1000 | 0x0c00 | 0x1400 => return by_name("en-US"),
        0x0004 => return by_name("zh-CN"),
        0x7c04 => return by_name("zh-TW"),
        0x7c14 => return by_name("nb-NO"),
        _ => {}
    }
    LOCALES
        .iter()
        .find(|locale| locale.lcid == lcid)
        .or_else(|| LOCALES.iter().find(|locale| locale.lcid & 0x3ff == lcid))
}

impl Locale {
    pub fn day_name(&self, monday_based: usize, abbreviated: bool) -> Option<&'static str> {
        if abbreviated {
            self.short_days
        } else {
            self.days
        }
        .split('|')
        .nth(monday_based)
    }
    pub fn month_name(&self, january_based: usize, abbreviated: bool) -> Option<&'static str> {
        if abbreviated {
            self.short_months
        } else {
            self.months
        }
        .split('|')
        .nth(january_based)
    }
}

pub fn info(locale: &Locale, kind: u32) -> Option<LocaleValue> {
    use LocaleValue::{Number, Text};
    let (lang, country) = locale.name.split_once('-').unwrap_or(("", ""));
    let kind = kind & !0xa000_0000;
    Some(match kind {
        0x0002 | 0x0072 => Text(locale.display_name),
        0x1001 => Text(locale.language),
        0x0004 => Text(locale.language_native),
        0x0001 | 0x0009 => Number(locale.lcid),
        0x0003 => Text(locale.abbreviation),
        0x0006 | 0x1002 => Text(locale.country),
        0x0008 => Text(locale.country_native),
        0x000c => Text(if locale.decimal == "," { ";" } else { "," }),
        0x000e | 0x0016 => Text(locale.decimal),
        0x000f | 0x0017 => Text(locale.thousand),
        0x0010 | 0x0018 => Text("3;0"),
        0x0011 => Number(locale.number_digits),
        0x0012 => Number(1),
        0x0013 => Text("0123456789"),
        0x0014 => Text(locale.currency),
        0x0015 => Text(locale.currency_iso),
        0x0019 | 0x001a => Number(locale.currency_digits),
        0x001b => Number(locale.positive_currency),
        0x001c => Number(locale.negative_currency),
        0x001d => Text(if locale.short_date.contains('.') {
            "."
        } else if locale.short_date.contains('-') {
            "-"
        } else {
            "/"
        }),
        0x001e => Text(":"),
        0x001f => Text(locale.short_date),
        0x0020 => Text(locale.long_date),
        0x0023 => Number(u32::from(locale.time_format.contains('H'))),
        0x0028 => Text(locale.am),
        0x0029 => Text(locale.pm),
        0x002a..=0x0030 => Text(locale.day_name((kind - 0x002a) as usize, false)?),
        0x0031..=0x0037 => Text(locale.day_name((kind - 0x0031) as usize, true)?),
        0x0038..=0x0043 => Text(locale.month_name((kind - 0x0038) as usize, false)?),
        0x0044..=0x004f => Text(locale.month_name((kind - 0x0044) as usize, true)?),
        0x0060..=0x0066 => Text(locale.day_name((kind - 0x0060) as usize, true)?),
        0x0050 => Text("+"),
        0x0051 => Text("-"),
        0x0059 => Text(lang),
        0x005a => Text(country),
        0x005c => Text(locale.name),
        0x0067 => Text(locale.iso3_language),
        0x0068 => Text(locale.iso3_country),
        0x1003 => Text(locale.time_format),
        0x1004 => Number(locale.codepage),
        0x1009 => Number(1),
        0x100a => Number(if matches!(country, "US" | "CA" | "MX") {
            1
        } else {
            9
        }),
        0x100b => Number(0),
        0x100c => Number(locale.first_day),
        0x100d => Number(u32::from(locale.first_day == 0) * 2),
        0x100e | 0x100f => Text(""),
        0x1010 => Number(locale.negative_number),
        0x1006 => Text("MMMM yyyy"),
        0x000d => Number(u32::from(country == "US")),
        0x006f => Text(locale.language),
        0x1005 => Number(u32::from(locale.time_format.starts_with("tt"))),
        0x0024 => Number(1),
        0x0025 => Number(u32::from(
            locale.time_format.contains("HH") || locale.time_format.contains("hh"),
        )),
        0x0026 => Number(u32::from(locale.short_date.contains("dd"))),
        0x0027 => Number(u32::from(locale.short_date.contains("MM"))),
        0x0021 | 0x0022 => Number(if locale.short_date.starts_with('y') {
            2
        } else if locale.short_date.starts_with('d') {
            1
        } else {
            0
        }),

        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalogue_round_trips() {
        for loc in LOCALES {
            assert_eq!(by_name(loc.name).unwrap().lcid, loc.lcid);
            assert_eq!(by_lcid(loc.lcid).unwrap().name, loc.name);
            assert_eq!(loc.days.split('|').count(), 7);
            assert_eq!(loc.months.split('|').count(), 12);
        }
        assert_eq!(by_name("FR").unwrap().name, "fr-FR");
        assert_eq!(name_to_lcid("en", true), Some(9));
        assert_eq!(lcid_to_name(9, true), Some("en"));
        assert_eq!(resolve_name("!x-sys-default-locale"), Some("en-US"));
        assert_eq!(name_to_lcid("zh-Hant", true), Some(0x7c04));
        assert_eq!(lcid_to_name(0x7c04, true), Some("zh-Hant"));
        assert_eq!(by_name("zh-Hant").unwrap().lcid, 0x0404);
        assert!(by_name("bogus").is_none());
        assert_eq!(
            info(by_name("ja-JP").unwrap(), 0x0038),
            Some(LocaleValue::Text("1月"))
        );
    }
}
