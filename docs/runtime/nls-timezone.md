# Timezones and National Language Support

This page describes Xenora's timezone engine and the bounded National Language
Support (NLS) surface exported through `kernel32.dll` and `normaliz.dll`. The
implementation is original Rust in `crates/loader/src/services/nls/` and
`crates/loader/src/services/locale.rs`; the typed declarations live in
`crates/loader/runtime/services.txt`, so the generated Win64 adapters in
`crates/loader/src/runtime_table.rs` dispatch every entry. No host regional
setting, timezone database or locale file is read: two machines produce the
same guest answers.

The contracts are taken from the public Microsoft Learn pages for
[`timezoneapi.h`](https://learn.microsoft.com/en-us/windows/win32/api/timezoneapi/),
[`datetimeapi.h`](https://learn.microsoft.com/en-us/windows/win32/api/datetimeapi/),
[`winnls.h`](https://learn.microsoft.com/en-us/windows/win32/api/winnls/),
[`stringapiset.h`](https://learn.microsoft.com/en-us/windows/win32/api/stringapiset/)
and
[`winnormalize.h`](https://learn.microsoft.com/en-us/windows/win32/api/winnormalize/),
together with [Unicode Standard Annex #15](https://www.unicode.org/reports/tr15/)
and [RFC 3492](https://www.rfc-editor.org/rfc/rfc3492). Agreement with those
documents is not a comparison with Windows or Xbox.

## Session timezone state

The session starts in UTC. `SetTimeZoneInformation` and
`SetDynamicTimeZoneInformation` replace the session zone; until one of them is
called, every local-time service keeps the pre-existing UTC behaviour. The
getters return `TIME_ZONE_ID_UNKNOWN` for UTC, `TIME_ZONE_ID_STANDARD` or
`TIME_ZONE_ID_DAYLIGHT` according to the session zone and the guest clock.

`TIME_ZONE_INFORMATION` is read and written at its exact x64 size of 172 bytes:
`Bias` at 0, `StandardName[32]` at 4, `StandardDate` at 68, `StandardBias` at
84, `DaylightName[32]` at 88, `DaylightDate` at 152 and `DaylightBias` at 168.
`DYNAMIC_TIME_ZONE_INFORMATION` adds `TimeZoneKeyName[128]` at 172 and
`DynamicDaylightTimeDisabled` at 428, for 432 bytes with deterministic zero
padding. `SYSTEMTIME` is the documented 16-byte structure.

The catalogue is deliberately representative rather than the Windows timezone
database:

| Key name | Base bias | Daylight rule |
| --- | --- | --- |
| `UTC` | 0 | none |
| `Pacific Standard Time` | 480 | second Sunday in March, first Sunday in November |
| `Central Europe Standard Time` | -60 | last Sunday in March and October |
| `Romance Standard Time` | -60 | last Sunday in March and October |
| `Tokyo Standard Time` | -540 | none |

Transition rules support the documented relative form (`wYear == 0` with a
weekday and an occurrence, where occurrence 5 means the last) and the absolute
form (`wYear != 0`). `GetTimeZoneInformationForYear` takes a
`DYNAMIC_TIME_ZONE_INFORMATION`: the zone named by `TimeZoneKeyName` is looked
up in the catalogue (an empty key, or a null information pointer, selects the
session zone, and an unknown key is refused). It validates the requested year
and returns the recurring rule itself (`wYear == 0`, `wDay` an occurrence), not
a date resolved for that year; an absolute rule that belongs to another year
has no transition to report and fails. `EnumDynamicTimeZoneInformation`
walks the five entries in the table order and answers `ERROR_NO_MORE_ITEMS`
past the end; `GetDynamicTimeZoneInformationEffectiveYears` reports the
catalogue's effective range. Unknown key names are not silently mapped to a
different zone.

`SystemTimeToTzSpecificLocalTime` and `TzSpecificLocalTimeToSystemTime` use a
supplied zone or, for a null zone pointer, the session zone.
`FileTimeToLocalFileTime` and `LocalFileTimeToFileTime` apply the active
session bias, including daylight time. A local time in the spring-forward gap
fails with `ERROR_INVALID_PARAMETER`; an ambiguous fall-back hour resolves to
standard time, matching the documented choice. FILETIME conversion is bounded
to the 1601..=30827 `SYSTEMTIME` range.

## Date, time and duration formatting

`GetDateFormatA/W/Ex`, `GetTimeFormatA/W/Ex` and `GetDurationFormatEx` accept
the caller's picture or select the locale's short date, long date, year/month,
month/day, time or duration picture. The date fields cover `d`, `dd`, `ddd`,
`dddd`, `M`, `MM`, `MMM`, `MMMM`, `y`, `yy`, `yyyy`, `gg` and quoted literals;
a quote inside a literal is doubled. A letter that is not one of the fields is
copied through unchanged, and `/` and `:` become the locale's separators. The
weekday is recomputed from the date, never trusted from the caller's
`wDayOfWeek`. Dates outside 1601..=30827 and invalid month/day combinations are
refused.

`DATE_SHORTDATE`, `DATE_LONGDATE`, `DATE_YEARMONTH` and `DATE_MONTHDAY` are
served from the catalogue. `DATE_USE_ALT_CALENDAR` and right-to-left reading
are refused because no alternate calendar or bidirectional layout data is
modelled. `LOCALE_NOUSEROVERRIDE` is accepted only with a null picture; a
caller-supplied date or time picture requires `dwFlags == 0` and fails with
`ERROR_INVALID_FLAGS` otherwise. The `GetDateFormatEx` calendar argument is
reserved and must be null; any non-null value fails with
`ERROR_INVALID_PARAMETER`.

The `A` forms take and return bytes. Xenora encodes their text as UTF-8, not the
host ANSI code page, and writes an unsigned `char` buffer. The `W` forms use
UTF-16LE. A zero capacity is a size query and returns the required number of
units or bytes, including the terminator. A null buffer with a nonzero capacity,
or a capacity smaller than the result, fails with
`ERROR_INSUFFICIENT_BUFFER`; a negative capacity is
`ERROR_INVALID_PARAMETER`. Unknown flags are `ERROR_INVALID_FLAGS`.

## Numbers and currency

`GetNumberFormatA/W/Ex` parse the public `NUMBERFMTW`/`NUMBERFMTA` layout:
`NumDigits` at 0, `LeadingZero` at 4, `Grouping` at 8, `lpDecimalSep` at 16,
`lpThousandSep` at 24 and `NegativeOrder` at 32 on x64. `Grouping` is the
documented decimal sequence of group sizes, so `3;2;0` is `32`: the
least-significant group has three digits and later groups have two. A sequence
without a terminating zero stops instead of repeating its last size.
`NegativeOrder` values 0 through 4 are implemented.

`GetCurrencyFormatA/W/Ex` parse `CURRENCYFMTW`/`CURRENCYFMTA`:
`NegativeOrder` at 32, `PositiveOrder` at 36 and `lpCurrencySymbol` at 40.
All sixteen documented negative orders (0 through 15) and the four positive
orders are implemented. The French catalogue places the symbol after the
amount and uses a narrow no-break space as its group separator; the German
catalogue uses `.` for groups and `,` for decimals.

A null format pointer selects the locale defaults. The input grammar is
independent of the locale: an optional leading `-`, ASCII digits and at most
one `.`; grouping separators, spaces, a leading `+`, currency symbols and a
second decimal point are refused with `ERROR_INVALID_PARAMETER`. A non-null
format record must carry both separator pointers, and `LOCALE_NOUSEROVERRIDE`
is accepted only when the format pointer is null. Unknown flags are
`ERROR_INVALID_FLAGS`; small buffers fail with `ERROR_INSUFFICIENT_BUFFER` and
report the exact required size on a size query.

## Locales and locale information

The catalogue contains the invariant culture (empty name), `en-US`, `en-GB`,
`fr-FR`, `de-DE`, `es-ES`, `ja-JP` and `zh-CN`. `GetLocaleInfoA/W/Ex`,
`GetCalendarInfoA/W/Ex`, `LCIDToLocaleName`, `ResolveLocaleName`,
`IsValidLocale`, `IsValidLocaleName` and the system/user default identity
queries are served from it. A null locale pointer or an empty locale name on
the `Ex` forms resolves to the default `en-US`, preserving the legacy runtime.
An unknown name or LCID is refused with `ERROR_INVALID_PARAMETER`.

The supported `LCTYPE` values include the language and country identifiers and
names, ISO 639 and ISO 3166 codes, list, decimal and thousand separators,
grouping and digit counts, native digits, currency symbol and placement,
short and long date pictures, time picture, AM/PM markers, all twelve month
names (full and abbreviated), all seven day names (full and abbreviated),
duration picture, reading layout, calendar type and era string. The public
`LOCALE_RETURN_NUMBER` flag writes a 32-bit number instead of its decimal text;
`LOCALE_NOUSEROVERRIDE` is accepted because there are no user overrides. A
negative `cchData` fails with `ERROR_INVALID_PARAMETER`.

## Collation, search and case mapping

`CompareStringEx`, `CompareStringOrdinal`, `FindNLSString(Ex)`,
`LCMapStringA/Ex`, `GetStringTypeA/ExA/ExW` and `FoldStringA/W` are
implemented over UTF-16 code units. The comparison modifiers supported are
`NORM_IGNORECASE`, `NORM_IGNORENONSPACE`, `NORM_IGNORESYMBOLS`,
`LINGUISTIC_IGNORECASE`, `LINGUISTIC_IGNOREDIACRITIC` and `SORT_STRINGSORT`.
Case mapping covers ASCII, Latin-1, Latin Extended-A and the Greek and
Cyrillic ranges listed in `collate.rs`.

This is code-unit order with those modifiers, not a full linguistic
collation: collation elements, contractions and locale tailorings are not
modelled. `LCMAP_SORTKEY` returns a deterministic Xenora byte key whose order
agrees with Xenora's comparison; it is not a byte-for-byte Windows sort key.
`LCMAP_BYTEREV` reverses the output's byte order, including that key. With
neither case flag the mapping is the identity. `FoldStringA/W` map case under
`MAP_LOWERCASE`/`MAP_UPPERCASE`, fold fullwidth characters only under
`MAP_FOLDCZONE` and expand the compatibility ligatures only under
`MAP_EXPAND_LIGATURES`. Title casing, full Unicode special casings
and word segmentation are refused or left unsupported rather than approximated.

`GetStringTypeW`/`A`/`ExA`/`ExW` serve `CT_CTYPE1`, from the `xenora-nls`
Unicode tables, and the bounded `CT_CTYPE3` table; the `CT_CTYPE2` bidirectional class table is refused with
`ERROR_INVALID_FLAGS` rather than answered with zeros.

A negative `cchSrc` puts the terminator in the result: the mapped string, the
character-type output and the return count all include it, as the reference
pages require. The ANSI forms read exactly `cchSrc` bytes when it is
non-negative, so a caller's counted buffer is never read past its end.
`CompareStringA/W`, `GetStringTypeW` and `LCMapStringW` use the same engine as
the `Ex` forms rather than a second, narrower implementation.

## Geolocation and code pages

`GetGeoInfoA/W/Ex`, `GetUserGeoID`, `SetUserGeoID` and `EnumSystemGeoID`
serve seven public nation IDs: United States (244), United Kingdom (826),
France (250), Germany (276), Spain (724), Japan (392) and China (156). The
fields include ISO 3166 alpha-2/alpha-3 codes, RFC 1766 tags, LCID, friendly
and official names, timezone and language lists, UN number, currency code and
symbol, dialing code and parent. Latitude and longitude are not modelled and
are refused.

`GetCPInfo`, `GetCPInfoExA/W`, `EnumSystemCodePagesA/W` and the codepage
conversion services describe the pages the existing `codepages.rs` engine
already handles. `CPINFOEXW` is 544 bytes (`CPINFOEXA` is 284), with `CodePage` at 20 and the
`WCHAR CodePageName[MAX_PATH]` array at 24; the pages are single-byte or UTF-8,
so the lead-byte table is empty and the default character is `?`. The wide form
writes the whole structure, name array included.

## Enumeration callbacks

`EnumSystemLocalesA/W/Ex`, `EnumDateFormatsA/W/Ex/ExEx`,
`EnumTimeFormatsA/W/Ex`, `EnumCalendarInfoA/W/Ex/ExEx`,
`EnumSystemGeoID` and `EnumSystemCodePagesA/W` allocate a small guest block per
entry, invoke the guest callback with the documented argument shape, free the
block when the callback returns, and stop immediately when the callback
returns `FALSE` (zero). A null callback or non-null reserved argument is
`ERROR_INVALID_PARAMETER`; unknown flags are `ERROR_INVALID_FLAGS`. The
enumerations are the catalogue's deterministic entries, not a host query.

## Unicode normalization and IDN

`normaliz.dll` exports `NormalizeString`, `IsNormalizedString`, `IdnToAscii`
and `IdnToUnicode`. `NormalizationC`, `NormalizationD`, `NormalizationKC` and
`NormalizationKD` map to canonical composition/decomposition and compatibility
composition/decomposition. Canonical decomposition covers the Latin, Greek and
Cyrillic repertoire the locale catalogue emits; Hangul decomposes and composes
algorithmically; a small compatibility table covers common ligatures, vulgar
fractions and fullwidth forms. Characters outside that bounded table are left
unchanged, which is a documented limitation rather than a claim of full
Unicode Character Database coverage.

Composition applies the standard blocking rule and canonical ordering uses the
combining classes carried by the table. The all-forms length `-1` includes the
terminator. A null destination with a zero length is a size query; a short
destination returns the negated required size and sets
`ERROR_INSUFFICIENT_BUFFER`. An unpaired surrogate is
`ERROR_NO_UNICODE_TRANSLATION`.

Punycode follows RFC 3492 with checked arithmetic, the `xn--` prefix and the
63/255 length limits, applied label by label. `bücher` becomes
`xn--bcher-kva` and `例え` becomes `xn--r8jz45g`; malformed A-labels fail with
`ERROR_INVALID_NAME`. `IdnToAscii` writes a narrow UTF-8 buffer and
`IdnToUnicode` writes UTF-16LE. Control characters U+0001 through U+0020 and
U+007F are refused in both directions, and `IDN_USE_STD3_ASCII_RULES` applies
the STD3 label rules. The bounded converter has no Unicode assignment table,
so it accepts unassigned code points whether or not `IDN_ALLOW_UNASSIGNED` is
set; the flag is accepted but changes nothing, which is a documented difference
from Windows. `IDN_EMAIL_ADDRESS`, `IDN_RAW_PUNYCODE` and unknown bits fail
with `ERROR_INVALID_FLAGS`.

## Evidence and limits

The implementation is witnessed by ten registry-level tests in
`crates/loader/tests/runtime_nls_timezone.rs` and an original freestanding
PE32+ x86-64 witness built by `fixtures/pe/nls-timezone/build.sh` and driven by
`crates/loader/tests/guest_nls_timezone.rs`. The guest checks UTC by default,
the Pacific daylight and standard conversions, `FileTimeToLocalFileTime`,
English/French/Japanese date, time and duration pictures, `NUMBERFMTW` and
`CURRENCYFMTW`, locale strings and `LOCALE_RETURN_NUMBER`, geolocation,
codepage and normalization information, comparison, search, case mapping,
folding, Punycode, and early-stopping locale and date callbacks. The
registry-level commands are:

```sh
cargo test --locked -p xenora-loader --test runtime_nls_timezone
cargo test --locked -p xenora-loader --test guest_nls_timezone
cargo test --locked -p xenora-loader --test runtime_datetime
cargo test --locked -p xenora-loader --test guest_locale_iso
cargo test --locked -p xenora-loader --test runtime_sysinfo
```

The guest passes locally on the ARM64 dynamic binary translator at scheduler
quanta 1 and 64 and on the x86-64 interpreter. This is local synthetic
evidence only.

Known limits:

- The timezone, locale, geolocation and code-page catalogues are
  representative sets, not the Windows NLS database or the IANA timezone
  database. An unknown name is refused.
- No host locale, host timezone or host Unicode normalization API is consulted.
- Comparison is not full linguistic collation; tailorings, contractions and
  Windows sort-key bytes are not reproduced.
- Normalization and case mapping cover the documented bounded repertoire, not
  every Unicode character or special casing.
- Alternate calendars, right-to-left layout, latitude/longitude geolocation
  fields and user locale overrides are not modelled.
- No Windows or Xbox runtime comparison, commercial-title compatibility or
  independent acceptance is claimed; independent review and maintainer
  acceptance remain pending.
