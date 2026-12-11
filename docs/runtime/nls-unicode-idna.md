# National Language Support, Unicode, IDN and time zones

The `xenora-nls` crate is an original, dependency-free Rust implementation of
Unicode primitives and a bounded synthetic desktop Win32 National Language
Support (NLS) profile. The loader exposes these through typed `kernel32.dll`
and `normaliz.dll` services and selected public API-set aliases.

## Unicode data and operations

`crates/nls/scripts/gen_ucd.py` requires Python 3.12 with Unicode Character
Database (UCD) 15.0.0. It uses the standard library only, without network
requests. It generates compact sorted property ranges, decomposition and
composition pairs, case mappings and width mappings, plus Unicode 3.2 and RFC 3454 Nameprep
properties derived from `unicodedata.ucd_3_2_0` and `stringprep`. Canonical composition
exclusions come from the UCD normalization result. The checked-in tables
carry the Unicode data attribution in
[the Unicode 15.0 license notice](../../licenses/Unicode-DFS-2016.txt) and
[the Unicode 3.2 data terms](../../licenses/Unicode-UCD-3.2.txt). The Rust algorithms
are covered by the project license.

All four Unicode normalization forms (NFC, NFD, NFKC, NFKD) use recursive
decomposition, stable canonical ordering and blocked composition, including
algorithmic Hangul decomposition and composition. The pure normalization
engine bounds expansion to 4,194,304 scalars. The runtime bounds string inputs
to 1,048,576 UTF-16 code units. Malformed UTF-16 fails explicitly. Signed
`NormalizeString` results distinguish required capacity from invalid indices.
An explicit input count preserves embedded NUL units, while a `-1` count
includes the terminator for transforms that produce strings.

The linguistic comparison and sort-key model uses a Unicode-derived four-level
ordering (base, diacritics, case and punctuation). Supported flags include
case, diacritic, symbol, kana and width insensitivity, Turkish linguistic
casing, and natural digit ordering without machine-integer conversion. Sort
keys are ordered bytewise consistently with the model's comparisons. Case,
width, kana, fold, character classification and substring search are bounded
Unicode-derived operations. Ordinal comparison operates on UTF-16 code units.
The Unicode standard-library properties do not encode Windows collation
weights, all Win32 linguistic tailorings or exact `CT_CTYPE1/2/3` bit tables.
The sort keys are Xenora-specific and should be persisted only with that profile.
Substring search is bounded to 4 KiB of UTF-8 input and a two-million
candidate-byte search budget.

## Internationalized domain names

All five public `normaliz.dll` entry points also bind through `kernel32.dll`.
The Punycode codec follows RFC 3492 with checked arithmetic and canonical
A-label validation. Domain preparation maps dot variants, lowercase and NFKC,
validates labels, checks the STD3 flag and DNS length bounds, and applies a
bounded IDNA2008-inspired classification, contextual and bidirectional policy.
Emoji and prohibited labels fail. Python's standard-library UCD does not expose
complete Script, Joining_Type or IDNA derived properties, so contextual checks
are conservative. `IdnToNameprepUnicode` instead applies the historical RFC 3491 profile,
including B.1/B.2 mappings, Unicode 3.2 NFKC, prohibited and bidi checks.
It leaves ACE labels as text and applies DNS and caller-selected STD3 bounds.
Exact Windows version-specific IDNA policy and complete IDNA2008 contextual
equivalence remain unverified. The Python `stringprep` B.2 mapping is filtered
against the Unicode 3.2 repertoire. Exhaustive comparison with the historical
RFC mapping appendix remains outstanding.

## Locale catalogue

The invariant profile and 26 regional profiles cover English (US/GB), French
(FR/CA), German, Spanish (ES/MX), Italian, Portuguese (BR/PT), Dutch, Polish,
Russian, Ukrainian, Turkish, Japanese, Korean, Chinese (CN/TW), Arabic (SA),
Hebrew, Swedish, Danish, Norwegian Bokmål, Finnish and Greek. Public LCID
assignments identify the profiles. Locale names resolve case-insensitively;
neutral language names select bounded defaults. The synthetic user and system
defaults remain en-US. Locale callbacks enumerate the catalogue, and metadata
supports numeric fields as well as UTF-16 or ANSI text. ANSI services follow
the runtime's existing codepage policy.

Regional calendar data supplies Gregorian date/time pictures, day and month
names, and numeric and currency conventions. Decimal formatting uses integer
string arithmetic, custom `NUMBERFMTW`/`CURRENCYFMTW`, explicit grouping and
negative/currency patterns, never host floating point. Unsupported metadata,
non-Gregorian calendars and unsupported picture flags return explicit errors.
Locale strings, date pictures, abbreviations, separators and codepage metadata
are authored synthetic defaults; Windows-version differences and user
customizations are outside this profile.

## Session time zones

The seven named profiles are UTC, Pacific Standard Time, Eastern Standard
Time, Central European Standard Time, GMT Standard Time, Tokyo Standard Time
and AUS Eastern Standard Time. UTC and Tokyo are fixed. Seasonal named rules
are modeled for 1999–2035, including the 2007 US change and historical Sydney
transition variations. The pure engine evaluates absolute and relative
`SYSTEMTIME` transitions with Gregorian validation, including leap years and
southern-hemisphere seasons. Custom fixed-rule structures can be set during a
session. Zone enumeration uses a representative year inside the supported
range when the injected clock is outside it. Named conversions outside the
seasonal range return an explicit error.

The classic and extended timezone APIs use their documented distinct gap and
overlap policies when choosing a bias for local-to-system conversions. The
172-byte `TIME_ZONE_INFORMATION` and 432-byte
`DYNAMIC_TIME_ZONE_INFORMATION` layouts are serialized explicitly. Setting
zone information changes the runtime session only, including `GetLocalTime`
and the default pictures' local clock; it does not change macOS settings.
The session starts in UTC. This model has no host registry or Windows zone
update service.

## Reproduction and evidence

Run from the repository root with native ARM64 development tools and Python
3.12 on `PATH`.

```sh
python3 crates/nls/scripts/gen_ucd.py --check
cargo test --locked -p xenora-nls
cargo test --locked -p xenora-loader --test runtime_nls_unicode_idna --test guest_nls_unicode_idna
fixtures/pe/nls-unicode-idna/build.sh --check
```

The Python oracle independently derives NFC/NFD/NFKC/NFKD, full casefold and
combining classes for every Unicode scalar and additional multi-character
strings. Secondary comparisons cover Punycode and a small shared IDNA
repertoire against Python, 19 RFC 3491 Nameprep labels (including historical
normalization corrections), and UTC/local conversion against the standard
library's IANA `zoneinfo` for seven zones over 1999–2035. Python's IDNA codec
implements the older profile, so it is used only for shared cases. Deterministic
mutation tests exercise broken UTF-16, invalid DNS labels, malformed numeric
input and invalid transition structures. The PE32+ witness uses the normal
production import registry and both guest CPU engines with scheduler quanta 1
and 64. See the claim registry for recorded verification results.

Sources include [Unicode UAX #15](https://www.unicode.org/reports/tr15/),
[RFC 3454](https://www.rfc-editor.org/rfc/rfc3454),
[RFC 3491](https://www.rfc-editor.org/rfc/rfc3491),
[RFC 3492](https://www.rfc-editor.org/rfc/rfc3492),
[RFC 5890](https://www.rfc-editor.org/rfc/rfc5890),
[RFC 5891](https://www.rfc-editor.org/rfc/rfc5891),
[RFC 5892](https://www.rfc-editor.org/rfc/rfc5892),
[RFC 5893](https://www.rfc-editor.org/rfc/rfc5893),
[Microsoft's public LCID specification](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-lcid/),
[Win32 NLS functions](https://learn.microsoft.com/en-us/windows/win32/intl/national-language-support-functions),
and [Win32 time zone functions](https://learn.microsoft.com/en-us/windows/win32/sysinfo/time-zone-functions).
Evidence concerns the local synthetic profile and public/stdlib-derived values.
Windows binary tables, Xbox hardware and commercial game execution have not
been compared or demonstrated. Independent maintainer acceptance is pending.
