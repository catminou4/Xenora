// SPDX-License-Identifier: GPL-3.0-or-later
//
// Original NLS and timezone witness. Every expectation comes from the public
// Microsoft Learn contracts named in docs/runtime/nls-timezone.md; this file
// does not use leaked or restricted material.

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef int i32;
typedef long long i64;

#define IMPORT __declspec(dllimport)
#define CHECK(condition) do { if (!(condition)) ExitProcess(__LINE__); } while (0)

IMPORT __declspec(noreturn) void ExitProcess(u32);
IMPORT u32 GetLastError(void);

typedef struct {
    u16 Year;
    u16 Month;
    u16 DayOfWeek;
    u16 Day;
    u16 Hour;
    u16 Minute;
    u16 Second;
    u16 Milliseconds;
} SYSTEMTIME;

typedef struct {
    i32 Bias;
    u16 StandardName[32];
    SYSTEMTIME StandardDate;
    i32 StandardBias;
    u16 DaylightName[32];
    SYSTEMTIME DaylightDate;
    i32 DaylightBias;
} TZINFO;

typedef struct {
    TZINFO Base;
    u16 TimeZoneKeyName[128];
    u8 DynamicDaylightTimeDisabled;
} DYNAMIC_TZINFO;

typedef struct {
    u32 Low;
    u32 High;
} FILETIME;

typedef struct {
    u32 NumDigits;
    u32 LeadingZero;
    u32 Grouping;
    const u16 *DecimalSep;
    const u16 *ThousandSep;
    u32 NegativeOrder;
} NUMBERFMT;

typedef struct {
    u32 NumDigits;
    u32 LeadingZero;
    u32 Grouping;
    const u16 *DecimalSep;
    const u16 *ThousandSep;
    u32 NegativeOrder;
    u32 PositiveOrder;
    const u16 *CurrencySymbol;
} CURRENCYFMT;

IMPORT u32 GetTimeZoneInformation(TZINFO *);
IMPORT i32 SetTimeZoneInformation(const TZINFO *);
IMPORT u32 GetDynamicTimeZoneInformation(DYNAMIC_TZINFO *);
IMPORT i32 SetDynamicTimeZoneInformation(const DYNAMIC_TZINFO *);
IMPORT i32 GetTimeZoneInformationForYear(u32, const DYNAMIC_TZINFO *, TZINFO *);
IMPORT i32 SystemTimeToTzSpecificLocalTime(const TZINFO *, const SYSTEMTIME *, SYSTEMTIME *);
IMPORT i32 TzSpecificLocalTimeToSystemTime(const TZINFO *, const SYSTEMTIME *, SYSTEMTIME *);
IMPORT u32 FileTimeToLocalFileTime(const FILETIME *, FILETIME *);
IMPORT u32 FileTimeToSystemTime(const FILETIME *, SYSTEMTIME *);
IMPORT u32 SystemTimeToFileTime(const SYSTEMTIME *, FILETIME *);

IMPORT i32 GetDateFormatA(u32, u32, const SYSTEMTIME *, const u16 *, char *, i32);
IMPORT i32 GetDateFormatW(u32, u32, const SYSTEMTIME *, const u16 *, u16 *, i32);
IMPORT i32 GetDateFormatEx(const u16 *, u32, const SYSTEMTIME *, const u16 *, u16 *, u32,
                           const u16 *);
IMPORT i32 GetTimeFormatA(u32, u32, const SYSTEMTIME *, const u16 *, char *, i32);
IMPORT i32 GetTimeFormatW(u32, u32, const SYSTEMTIME *, const u16 *, u16 *, i32);
IMPORT i32 GetTimeFormatEx(const u16 *, u32, const SYSTEMTIME *, const u16 *, u16 *, u32);
IMPORT i32 GetDurationFormatEx(const u16 *, u32, const SYSTEMTIME *, u64, const u16 *, u16 *,
                               i32);
IMPORT i32 GetNumberFormatA(u32, u32, const char *, const void *, char *, i32);
IMPORT i32 GetNumberFormatW(u32, u32, const u16 *, const NUMBERFMT *, u16 *, i32);
IMPORT i32 GetNumberFormatEx(const u16 *, u32, const u16 *, const NUMBERFMT *, u16 *, i32);
IMPORT i32 GetCurrencyFormatW(u32, u32, const u16 *, const CURRENCYFMT *, u16 *, i32);
IMPORT i32 GetLocaleInfoW(u32, u32, void *, i32);
IMPORT i32 GetLocaleInfoEx(const u16 *, u32, void *, i32);
IMPORT i32 GetCPInfoExW(u32, u32, void *);
IMPORT i32 GetGeoInfoW(u32, u32, u16 *, i32, u32);

typedef i32 (*LOCALE_ENUM_PROC)(u16 *, u32, i64);
typedef i32 (*DATE_ENUM_PROC)(u16 *, u32, i64);
IMPORT i32 EnumSystemLocalesEx(LOCALE_ENUM_PROC, u32, i64, void *);
IMPORT i32 EnumDateFormatsExEx(DATE_ENUM_PROC, const u16 *, u32, i64);

IMPORT i32 CompareStringEx(const u16 *, u32, const u16 *, i32, const u16 *, i32, const u16 *,
                           const u16 *, i64);
IMPORT i32 FindNLSStringEx(const u16 *, u32, const u16 *, i32, const u16 *, i32, i32 *,
                           const u16 *, const u16 *, i64);
IMPORT i32 LCMapStringEx(const u16 *, u32, const u16 *, i32, u16 *, i32, const u16 *,
                         const u16 *, i64);
IMPORT i32 FoldStringW(u32, const u16 *, i32, u16 *, i32);

IMPORT i32 NormalizeString(i32, const u16 *, i32, u16 *, i32);
IMPORT i32 IsNormalizedString(i32, const u16 *, i32);
IMPORT i32 IdnToAscii(u32, const u16 *, i32, char *, i32);
IMPORT i32 IdnToUnicode(u32, const u16 *, i32, u16 *, i32);

enum {
    EN_US = 0x0409, JA_JP = 0x0411,
    INVALID_PARAMETER = 87, INSUFFICIENT_BUFFER = 122, INVALID_NAME = 123,
    TIME_ZONE_ID_UNKNOWN = 0,
    NORM_IGNORECASE = 1, FIND_FROMSTART = 0x00400000,
    LCMAP_UPPERCASE = 0x00000200, MAP_FOLDCZONE = 0x00000010,
    LOCALE_SDECIMAL = 0x0000000e, LOCALE_SISO639LANGNAME = 0x00000059,
    LOCALE_IDIGITS = 0x00000011, LOCALE_RETURN_NUMBER = 0x20000000,
    NORMALIZATION_C = 1, NORMALIZATION_D = 2
};

#define TIME_ZONE_ID_INVALID 0xffffffffu

static const u16 en_us[] = L"en-US";
static const u16 fr_fr[] = L"fr-FR";
static const u16 ja_jp[] = L"ja-JP";
static const u16 dot[] = L".";
static const u16 comma[] = L",";
static const u16 dollar[] = L"$";
static const u16 duration_picture[] = L"hh:mm:ss";
static const u16 bucher[] = L"b\u00fccher";
static const u16 a_label[] = L"xn--bcher-kva";
static const u16 malformed_label[] = L"xn--$$$";
static const u16 e_acute[] = L"\u00e9";
static const u16 e_combining[] = L"e\u0301";
static const u16 ecole_lower[] = L"\u00e9cole";
static const u16 ecole_upper[] = L"\u00c9COLE";
static const u16 fullwidth_ab[] = L"\uff21\uff22";
static const u16 hello_world[] = L"hello world";
static const u16 world[] = L"world";

static TZINFO zone;
static DYNAMIC_TZINFO dynamic_zone;
static TZINFO year_zone;
static SYSTEMTIME utc_time;
static SYSTEMTIME local_time;
static SYSTEMTIME round_trip;
static FILETIME utc_filetime;
static FILETIME local_filetime;
static NUMBERFMT number_format;
static CURRENCYFMT currency_format;
static u16 text[128];
static u16 text2[128];
static char narrow[128];
// CPINFOEXW is 544 bytes on x64; one guard byte past it detects an overrun.
static u8 cp_info[560];
static int found;

static void copy_name(u16 *destination, const u16 *source) {
    while (*source != 0) {
        *destination++ = *source++;
    }
    *destination = 0;
}

static i32 equal_wide(const u16 *left, const u16 *right) {
    while (*left != 0 && *left == *right) {
        ++left;
        ++right;
    }
    return *left == *right;
}

static i32 equal_narrow(const char *left, const char *right) {
    while (*left != 0 && *left == *right) {
        ++left;
        ++right;
    }
    return *left == *right;
}

static void pacific_zone(TZINFO *value) {
    value->Bias = 480;
    copy_name(value->StandardName, L"Pacific Standard Time");
    value->StandardDate.Year = 0;
    value->StandardDate.Month = 11;
    value->StandardDate.DayOfWeek = 0;
    value->StandardDate.Day = 1;
    value->StandardDate.Hour = 2;
    value->StandardDate.Minute = 0;
    value->StandardDate.Second = 0;
    value->StandardDate.Milliseconds = 0;
    value->StandardBias = 0;
    copy_name(value->DaylightName, L"Pacific Daylight Time");
    value->DaylightDate.Year = 0;
    value->DaylightDate.Month = 3;
    value->DaylightDate.DayOfWeek = 0;
    value->DaylightDate.Day = 2;
    value->DaylightDate.Hour = 2;
    value->DaylightDate.Minute = 0;
    value->DaylightDate.Second = 0;
    value->DaylightDate.Milliseconds = 0;
    value->DaylightBias = -60;
}

static void date_at(u16 year, u16 month, u16 day, u16 hour) {
    utc_time.Year = year;
    utc_time.Month = month;
    utc_time.DayOfWeek = 0;
    utc_time.Day = day;
    utc_time.Hour = hour;
    utc_time.Minute = 0;
    utc_time.Second = 0;
    utc_time.Milliseconds = 0;
}

static i32 locale_callback(u16 *name, u32 flags, i64 lparam) {
    int *count = (int *)lparam;
    if (name == 0 || flags != 0) {
        return 0;
    }
    ++*count;
    return *count < 2;
}

static i32 date_callback(u16 *format, u32 calendar, i64 lparam) {
    int *count = (int *)lparam;
    if (format == 0 || calendar != 1) {
        return 0;
    }
    ++*count;
    return 0;
}

void entry(void) {
    // UTC is the initial session zone and the legacy behaviour is preserved.
    CHECK(GetTimeZoneInformation(&zone) == TIME_ZONE_ID_UNKNOWN);
    CHECK(zone.Bias == 0);
    CHECK(equal_wide(zone.StandardName, L"Coordinated Universal Time"));
    CHECK(GetTimeZoneInformation(0) == TIME_ZONE_ID_INVALID);
    CHECK(GetLastError() == INVALID_PARAMETER);

    // Configure the Pacific zone with relative daylight rules.
    pacific_zone(&zone);
    CHECK(SetTimeZoneInformation(&zone) == 1);
    CHECK(GetDynamicTimeZoneInformation(&dynamic_zone) == TIME_ZONE_ID_UNKNOWN ||
          dynamic_zone.Base.Bias == 480);
    CHECK(dynamic_zone.Base.Bias == 480);
    CHECK(equal_wide(dynamic_zone.TimeZoneKeyName, L"Pacific Standard Time"));
    // The documented API names the zone through a dynamic structure; the
    // catalogue supplies the United States rule, first Sunday in November.
    CHECK(GetTimeZoneInformationForYear(2024, &dynamic_zone, &year_zone) == 1);
    CHECK(year_zone.StandardDate.Year == 0);
    CHECK(year_zone.StandardDate.Month == 11);
    CHECK(year_zone.StandardDate.Day == 1);
    CHECK(year_zone.DaylightDate.Month == 3);
    CHECK(year_zone.DaylightDate.Day == 2);

    // A summer UTC instant becomes 05:00 Pacific daylight time; winter is
    // 04:00 Pacific standard time, and both round-trip.
    date_at(2024, 7, 1, 12);
    CHECK(SystemTimeToTzSpecificLocalTime(&zone, &utc_time, &local_time) == 1);
    CHECK(local_time.Hour == 5 && local_time.Day == 1);
    CHECK(TzSpecificLocalTimeToSystemTime(&zone, &local_time, &round_trip) == 1);
    CHECK(round_trip.Hour == 12 && round_trip.Day == 1);
    date_at(2024, 1, 15, 12);
    CHECK(SystemTimeToTzSpecificLocalTime(0, &utc_time, &local_time) == 1);
    CHECK(local_time.Hour == 4 && local_time.Day == 15);
    CHECK(TzSpecificLocalTimeToSystemTime(0, &local_time, &round_trip) == 1);
    CHECK(round_trip.Hour == 12 && round_trip.Day == 15);

    // FileTimeToLocalFileTime applies the active session bias.
    CHECK(SystemTimeToFileTime(&utc_time, &utc_filetime) != 0);
    CHECK(FileTimeToLocalFileTime(&utc_filetime, &local_filetime) != 0);
    CHECK(FileTimeToSystemTime(&local_filetime, &local_time) != 0);
    CHECK(local_time.Hour == 4 && local_time.Day == 15);

    // Dynamic configuration accepts the same rules through its key name.
    pacific_zone(&dynamic_zone.Base);
    copy_name(dynamic_zone.TimeZoneKeyName, L"Pacific Standard Time");
    dynamic_zone.DynamicDaylightTimeDisabled = 0;
    CHECK(SetDynamicTimeZoneInformation(&dynamic_zone) == 1);
    CHECK(GetDynamicTimeZoneInformation(&dynamic_zone) == TIME_ZONE_ID_UNKNOWN ||
          dynamic_zone.Base.Bias == 480);
    CHECK(dynamic_zone.Base.Bias == 480);

    // Date and time pictures in English, French and Japanese, in A, W and Ex.
    date_at(2024, 2, 29, 13);
    utc_time.Minute = 4;
    utc_time.Second = 5;
    CHECK(GetDateFormatW(EN_US, 0, &utc_time, 0, text, 64) == 10);
    CHECK(equal_wide(text, L"2/29/2024"));
    CHECK(GetDateFormatA(EN_US, 0, &utc_time, 0, narrow, 64) == 10);
    CHECK(equal_narrow(narrow, "2/29/2024"));
    CHECK(GetDateFormatEx(fr_fr, 0, &utc_time, 0, text, 64, 0) == 11);
    CHECK(equal_wide(text, L"29/02/2024"));
    CHECK(GetDateFormatA(JA_JP, 0, &utc_time, 0, narrow, 64) == 11);
    CHECK(equal_narrow(narrow, "2024/02/29"));
    CHECK(GetDateFormatEx(fr_fr, 0, &utc_time, 0, 0, 0, 0) == 11);
    CHECK(GetDateFormatEx(fr_fr, 0, &utc_time, 0, text, 4, 0) == 0);
    CHECK(GetLastError() == INSUFFICIENT_BUFFER);
    CHECK(GetDateFormatEx(L"zz-ZZ", 0, &utc_time, 0, text, 64, 0) == 0);
    CHECK(GetLastError() == INVALID_PARAMETER);

    CHECK(GetTimeFormatW(EN_US, 0, &utc_time, 0, text, 64) == 11);
    CHECK(equal_wide(text, L"1:04:05 PM"));
    CHECK(GetTimeFormatA(EN_US, 0, &utc_time, 0, narrow, 64) == 11);
    CHECK(equal_narrow(narrow, "1:04:05 PM"));
    CHECK(GetTimeFormatEx(ja_jp, 0, &utc_time, 0, text, 64) == 9);
    CHECK(equal_wide(text, L"13:04:05"));
    CHECK(GetDurationFormatEx(en_us, 0, 0, 37232500000ULL, duration_picture, text, 64) == 9);
    CHECK(equal_wide(text, L"01:02:03"));

    // Numbers, currency and the custom NUMBERFMTW/CURRENCYFMTW layouts.
    CHECK(GetNumberFormatW(EN_US, 0, L"1234.5", 0, text, 64) == 9);
    CHECK(equal_wide(text, L"1,234.50"));
    CHECK(GetNumberFormatA(EN_US, 0, "1234.5", 0, narrow, 64) == 9);
    CHECK(equal_narrow(narrow, "1,234.50"));
    CHECK(GetNumberFormatEx(L"de-DE", 0, L"1234567.891", 0, text, 64) == 13);
    CHECK(equal_wide(text, L"1.234.567,89"));

    number_format.NumDigits = 2;
    number_format.LeadingZero = 1;
    number_format.Grouping = 32;
    number_format.DecimalSep = dot;
    number_format.ThousandSep = comma;
    number_format.NegativeOrder = 1;
    CHECK(GetNumberFormatW(EN_US, 0, L"123456789", &number_format, text, 64) == 16);
    CHECK(equal_wide(text, L"12,34,56,789.00"));

    currency_format.NumDigits = 2;
    currency_format.LeadingZero = 1;
    currency_format.Grouping = 3;
    currency_format.DecimalSep = dot;
    currency_format.ThousandSep = comma;
    currency_format.NegativeOrder = 0;
    currency_format.PositiveOrder = 0;
    currency_format.CurrencySymbol = dollar;
    CHECK(GetCurrencyFormatW(EN_US, 0, L"1234.5", &currency_format, text, 64) == 10);
    CHECK(equal_wide(text, L"$1,234.50"));

    // Locale information: strings and LOCALE_RETURN_NUMBER.
    CHECK(GetLocaleInfoEx(fr_fr, LOCALE_SDECIMAL, text, 8) == 2);
    CHECK(equal_wide(text, L","));
    CHECK(GetLocaleInfoW(EN_US, LOCALE_SISO639LANGNAME, text, 8) == 3);
    CHECK(equal_wide(text, L"en"));
    CHECK(GetLocaleInfoEx(fr_fr, LOCALE_RETURN_NUMBER | LOCALE_IDIGITS, text, 8) == 2);
    CHECK(*(u32 *)text == 2);

    // Geolocation and code page information.
    CHECK(GetGeoInfoW(250, 4, text, 8, 0) == 3);
    CHECK(equal_wide(text, L"FR"));
    CHECK(GetGeoInfoW(250, 8, text, 16, 0) == 7);
    CHECK(equal_wide(text, L"France"));
    cp_info[544] = 0x5A;
    CHECK(GetCPInfoExW(1252, 0, cp_info) == 1);
    CHECK(*(u32 *)(cp_info + 20) == 1252);
    CHECK(equal_wide((const u16 *)(cp_info + 24), L"windows-1252"));
    CHECK(cp_info[543] == 0 && cp_info[544] == 0x5A);
    CHECK(GetCPInfoExW(1252, 1, cp_info) == 0);
    CHECK(GetLastError() == INVALID_PARAMETER);

    // String comparison, substring search, case mapping and folding.
    CHECK(CompareStringEx(fr_fr, NORM_IGNORECASE, ecole_lower, -1, ecole_upper, -1, 0, 0, 0) == 2);
    CHECK(FindNLSStringEx(en_us, FIND_FROMSTART, hello_world, -1, world, -1, &found, 0, 0, 0) == 6);
    CHECK(found == 5);
    // A -1 source count includes the terminator in the written count.
    CHECK(LCMapStringEx(fr_fr, LCMAP_UPPERCASE, ecole_lower, -1, text2, 16, 0, 0, 0) == 6);
    CHECK(equal_wide(text2, ecole_upper));
    CHECK(FoldStringW(MAP_FOLDCZONE, fullwidth_ab, -1, text2, 16) == 3);
    CHECK(equal_wide(text2, L"AB"));

    // normaliz.dll: NFD/NFC and the RFC 3492 IDN vectors.
    CHECK(NormalizeString(NORMALIZATION_D, e_acute, -1, text2, 16) == 3);
    CHECK(text2[0] == (u16)'e' && text2[1] == 0x0301);
    CHECK(IsNormalizedString(NORMALIZATION_C, e_acute, -1) == 1);
    CHECK(IsNormalizedString(NORMALIZATION_D, e_acute, -1) == 0);
    CHECK(NormalizeString(NORMALIZATION_C, e_combining, -1, text, 16) == 2);
    CHECK(equal_wide(text, e_acute));
    CHECK(IdnToAscii(0, bucher, -1, narrow, 64) == 14);
    CHECK(equal_narrow(narrow, "xn--bcher-kva"));
    CHECK(IdnToUnicode(0, a_label, -1, text, 64) == 7);
    CHECK(equal_wide(text, bucher));
    CHECK(IdnToUnicode(0, malformed_label, -1, text, 64) == 0);
    CHECK(GetLastError() == INVALID_NAME);

    // Guest callbacks, including the documented stop on FALSE.
    int locale_count = 0;
    CHECK(EnumSystemLocalesEx(locale_callback, 0, (i64)&locale_count, 0) == 0);
    CHECK(locale_count == 2);
    int date_count = 0;
    CHECK(EnumDateFormatsExEx(date_callback, en_us, 1, (i64)&date_count) == 0);
    CHECK(date_count == 1);
    CHECK(EnumSystemLocalesEx(0, 0, 0, 0) == 0);
    CHECK(GetLastError() == INVALID_PARAMETER);

    ExitProcess(0);
}
