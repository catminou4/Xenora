#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent expected values from Python Unicode 15.0.0 normalization."""
import datetime as dt
import random
import struct
import sys
import unicodedata
from zoneinfo import ZoneInfo

FORMS = ("NFC", "NFD", "NFKC", "NFKD")


def cases():
    for cp in range(0x110000):
        if not 0xD800 <= cp <= 0xDFFF:
            yield chr(cp)
    yield from (
        "Z\u0301\u0327\u0315\u0300\u0345",
        "\u0301\u0327\u0300a\u0315\u0301",
        "\u1100\u1161\u11a8", "\uac00\u11a8", "ﬁßİﬀ",
        "\u0301" * 1000 + "\u0327" * 500,
        "\u0958\u0959\u0f73\u212b",
        "\u1100\u0301\u1161",
    )
    randomizer = random.Random(0x15)
    alphabet = "ZabcﬁßİﬀÅ각" + "".join(map(chr, range(0x300, 0x370)))
    for _ in range(2000):
        yield "".join(randomizer.choices(alphabet, k=randomizer.randrange(64)))


def unicode_oracle():
    out = sys.stdout.buffer
    for case in cases():
        values = [case, *(unicodedata.normalize(form, case) for form in FORMS), case.casefold()]
        record = bytearray()
        for value in values:
            encoded = value.encode("utf-8")
            record += struct.pack("<H", len(encoded))
            record += encoded
        record += bytes(unicodedata.combining(c) for c in case)
        out.write(record)


def punycode_oracle():
    # Punycode is independent of DNS label validation and IDNA version.
    rng = random.Random(3492)
    cases = ["", "abc", "bücher", "mañana", "日本語", "😀", "例え", "faß", "a-b"]
    alphabet = "aBcZ-09éñﬁßİ你好世界" + "".join(
        chr(cp) for cp in range(0x300, 0x370)
    )
    for index in range(1024):
        if index % 2:
            cases.append("".join(rng.choices(alphabet, k=rng.randrange(48))))
        else:
            points = [rng.randrange(0x110000) for _ in range(rng.randrange(24))]
            cases.append("".join(chr(cp) for cp in points if not 0xD800 <= cp <= 0xDFFF))
    for case in cases:
        encoded = case.encode("punycode")
        assert encoded.decode("punycode") == case
        print("P", case.encode("utf-8").hex(), encoded.hex(), sep="\t")
    # A deliberately restricted intersection of IDNA2003 and the implemented
    # IDNA2008-derived DNS profile. Do not use the old codec as an IDNA2008
    # oracle for changed mappings (e.g. sharp S, join controls).
    for case in ("bücher.example", "mañana.org", "例え.日本語", "e\u0301.org", "example.com"):
        print("I", case.encode().hex(), case.encode("idna").hex(), sep="\t")


def systemtime(instant):
    # ISO weekday Monday=0, Win32 Sunday=0.
    return ",".join(map(str, (
        instant.year, instant.month, (instant.weekday() + 1) % 7,
        instant.day, instant.hour, instant.minute, instant.second,
        instant.microsecond // 1000,
    )))


def timezone_oracle():
    # zoneinfo reads the host's publicly installed IANA zone database, never
    # the Windows registry and never the Rust implementation's rules.
    zones = {
        "UTC": "UTC",
        "Pacific Standard Time": "America/Los_Angeles",
        "Eastern Standard Time": "America/New_York",
        "Central European Standard Time": "Europe/Prague",
        "GMT Standard Time": "Europe/London",
        "Tokyo Standard Time": "Asia/Tokyo",
        "AUS Eastern Standard Time": "Australia/Sydney",
    }
    first = dt.datetime(1999, 1, 1, tzinfo=dt.UTC)
    end = dt.datetime(2036, 1, 1, tzinfo=dt.UTC)
    day = dt.timedelta(days=1)
    second = dt.timedelta(seconds=1)
    for windows, iana in zones.items():
        zone = ZoneInfo(iana)

        def emit(utc):
            local = utc.astimezone(zone)
            if not (1999 <= local.year <= 2035):
                return
            reverse = local.replace(fold=0).astimezone(dt.UTC)
            print("Z", windows, systemtime(utc), systemtime(local),
                  systemtime(reverse), sep="\t")

        now = first
        while now < end:
            later = now + day
            # Daily samples cover all calendar days, including leap days.
            emit(now + dt.timedelta(hours=12))
            if now.astimezone(zone).utcoffset() != later.astimezone(zone).utcoffset():
                # Independently locate the transition by binary search using
                # IANA's offsets and include both sides at second precision.
                lo, hi = now, later
                initial = lo.astimezone(zone).utcoffset()
                while hi - lo > second:
                    mid = lo + second * ((hi - lo) // second // 2)
                    if mid.astimezone(zone).utcoffset() == initial:
                        lo = mid
                    else:
                        hi = mid
                emit(lo)
                emit(hi)
            now = later


def main():
    if sys.version_info[:2] != (3, 12) or unicodedata.unidata_version != "15.0.0":
        raise SystemExit("Python 3.12 with UCD 15.0.0 required")
    if len(sys.argv) == 1:
        unicode_oracle()
    elif sys.argv[1:] == ["--ancillary"]:
        punycode_oracle()
        timezone_oracle()
    else:
        raise SystemExit("usage: nls_oracle.py [--ancillary]")


if __name__ == "__main__":
    main()
