#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Generate scalar property ranges and mappings from Python 3.12 UCD 15.0.0."""
import argparse
from pathlib import Path
import sys
import stringprep
import unicodedata as u

OUT = Path(__file__).resolve().parents[1] / "src" / "ucd_data.rs"


def table(name, typ, rows):
    return f"#[rustfmt::skip]\npub(super) static {name}: &[{typ}] = &[\n" + "".join(
        f"    {row},\n" for row in rows
    ) + "];\n\n"


def quoted(value):
    return '"' + value + '"'


def nameprep_tables():
    """Derive Unicode 3.2 normalization and RFC 3454 Nameprep properties."""
    db = u.ucd_3_2_0
    ranges, mappings, decompositions, compositions = [], [], [], []
    prohibited = (
        stringprep.in_table_c12, stringprep.in_table_c22,
        stringprep.in_table_c3, stringprep.in_table_c4,
        stringprep.in_table_c5, stringprep.in_table_c6,
        stringprep.in_table_c7, stringprep.in_table_c8,
        stringprep.in_table_c9,
    )
    for cp in range(0x110000):
        if 0xd800 <= cp <= 0xdfff:
            continue
        c = chr(cp)
        unassigned = stringprep.in_table_a1(c)
        properties = (
            int(unassigned)
            | (int(any(check(c) for check in prohibited)) << 1)
            | (int(stringprep.in_table_d1(c)) << 2)
            | (int(stringprep.in_table_d2(c)) << 3)
        )
        values = (db.combining(c), properties)
        if not ranges or ranges[-1][1] + 1 != cp or ranges[-1][2] != values:
            ranges.append([cp, cp, values])
        else:
            ranges[-1][1] = cp
        if unassigned:
            continue
        mapped = "" if stringprep.in_table_b1(c) else stringprep.map_table_b2(c)
        # The stdlib B.2 helper uses the interpreter's lowercase mapping for
        # ordinary letters. A mapping introduced after Unicode 3.2 must not
        # enter the versioned repertoire.
        if any(stringprep.in_table_a1(member) for member in mapped):
            mapped = c
        if mapped != c:
            mappings.append((cp, list(map(ord, mapped))))
        # Full NFKD includes the historic normalization corrections used by
        # Python's Unicode 3.2 normalizer. Hangul uses the shared algorithm.
        if not 0xac00 <= cp <= 0xd7a3:
            decomposed = db.normalize("NFKD", c)
            if decomposed != c:
                decompositions.append((cp, list(map(ord, decomposed))))
        raw = db.decomposition(c)
        if raw and not raw.startswith("<"):
            seq = [int(x, 16) for x in raw.split()]
            if len(seq) == 2 and db.normalize("NFC", "".join(map(chr, seq))) == c:
                compositions.append((seq[0], seq[1], cp))
    seqstr = lambda seq: "&[" + ", ".join(map(str, seq)) + "]"
    result = "// RFC 3491 Nameprep data derived from Python 3.12 stdlib\n"
    result += "// stringprep (RFC 3454) and unicodedata.ucd_3_2_0 (Unicode 3.2).\n"
    result += "// Unicode 3.2 data copyright © 1991-2002 Unicode, Inc.\n"
    result += "// See licenses/Unicode-UCD-3.2.txt.\n\n"
    result += table("NAMEPREP_RANGES", "(u32, u32, u8, u8)", (
        f"({start}, {end}, {ccc}, {flags})"
        for start, end, (ccc, flags) in ranges
    ))
    for name, rows in (("NAMEPREP_MAP", mappings), ("NAMEPREP_NFKD", decompositions)):
        result += table(name, "(u32, &[u32])", (
            f"({cp}, {seqstr(seq)})" for cp, seq in rows
        ))
    result += table("NAMEPREP_COMPOSITIONS", "(u32, u32, u32)", (
        f"({a}, {b}, {c})" for a, b, c in sorted(compositions)
    ))
    return result


def generate():
    if sys.version_info[:2] != (3, 12) or u.unidata_version != "15.0.0":
        raise SystemExit("Python 3.12 with UCD 15.0.0 required")
    ranges, decomps, compositions, lower, upper, fold, title, width = (
        [] for _ in range(8)
    )
    for cp in range(0x110000):
        if 0xD800 <= cp <= 0xDFFF:
            continue
        c = chr(cp)
        category = u.category(c)
        digit = u.decimal(c, -1)
        numeric_digit = u.digit(c, -1)
        props = (category, u.combining(c), u.bidirectional(c),
                 u.east_asian_width(c), digit, numeric_digit, c.isupper(),
                 c.islower(), c.isspace())
        if not ranges or ranges[-1][1] + 1 != cp or ranges[-1][2] != props:
            ranges.append([cp, cp, props])
        else:
            ranges[-1][1] = cp
        if raw := u.decomposition(c):
            tokens = raw.split()
            kind = tokens.pop(0) if tokens[0].startswith("<") else ""
            seq = [int(x, 16) for x in tokens]
            decomps.append((cp, bool(kind), seq))
            if kind in ("<wide>", "<narrow>"):
                width.append((cp, seq))
            if not kind and len(seq) == 2 and u.normalize("NFC", "".join(map(chr, seq))) == c:
                compositions.append((seq[0], seq[1], cp))
        for rows, mapped in ((lower, c.lower()), (upper, c.upper()),
                             (fold, c.casefold()), (title, c.title())):
            if mapped != c:
                rows.append((cp, list(map(ord, mapped))))
    boolstr = lambda b: str(b).lower()
    seqstr = lambda seq: "&[" + ", ".join(map(str, seq)) + "]"
    result = "// SPDX-License-Identifier: GPL-3.0-or-later\n// Generated by scripts/gen_ucd.py. Unicode 15.0.0.\n// Unicode data: Copyright © 1991-2022 Unicode, Inc.\n// See licenses/Unicode-DFS-2016.txt.\n\n"
    result += table("RANGES", "super::Range", (
        f"({start}, {end}, {quoted(gc)}, {ccc}, {quoted(bidi)}, {quoted(eaw)}, {d}, {nd}, {boolstr(upper)}, {boolstr(lower)}, {boolstr(space)})"
        for start, end, (gc, ccc, bidi, eaw, d, nd, upper, lower, space) in ranges
    ))
    result += table("DECOMPS", "(u32, bool, &[u32])",
                    (f"({cp}, {boolstr(compat)}, {seqstr(seq)})" for cp, compat, seq in decomps))
    result += table("COMPOSITIONS", "(u32, u32, u32)",
                    (f"({a}, {b}, {c})" for a, b, c in sorted(compositions)))
    for name, rows in (("LOWER", lower), ("UPPER", upper), ("FOLD", fold),
                       ("TITLE", title), ("WIDTH", width)):
        result += table(name, "(u32, &[u32])",
                        (f"({cp}, {seqstr(seq)})" for cp, seq in rows))
    result += nameprep_tables()
    return result.rstrip() + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    content = generate()
    if args.check:
        if not OUT.exists() or OUT.read_text() != content:
            raise SystemExit(f"Stale generated table: {OUT}")
    else:
        OUT.write_text(content)


if __name__ == "__main__":
    main()
