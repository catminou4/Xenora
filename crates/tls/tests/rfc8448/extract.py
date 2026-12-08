#!/usr/bin/env python3
"""Extract the octet strings of the RFC 8448 TLS 1.3 traces into trace.tsv.

Usage: extract.py rfc8448.txt [--check]

The input is the plain-text RFC from https://www.rfc-editor.org/rfc/rfc8448.txt.
The script only copies printed hex; it computes nothing, so the values stay
independent of the code they are used to test. Every field's byte count is
checked against the count the RFC prints next to it.

Columns: trace section, step number inside the section, role, step title,
field name, hex octets.
"""
import pathlib
import re
import sys

FIELD = re.compile(r"^      (\S.*?) \((\d+) octets\):\s*(.*)$")
KEY = re.compile(r"^   (modulus \(public\)|public exponent|private exponent):\s+([0-9a-f ]+)$")
STEP = re.compile(r"^   \{(client|server)\}\s+(.*)$")
SECTION = re.compile(r"^(\d)\.  ")
HEX = re.compile(r"^[0-9a-f]{2}( [0-9a-f]{2})*$")
PAGE = re.compile(r"^(\f|Thomson\s+Informational|RFC 8448\s+TLS 1\.3 Traces)")


def rows(text):
    lines = [l.rstrip() for l in text.replace("\f", "\n").split("\n")]
    lines = [l for l in lines if l and not PAGE.match(l)]
    section, step, role, title = 0, 0, "", ""
    index = 0
    while index < len(lines):
        line = lines[index]
        index += 1
        if m := SECTION.match(line):
            section, step = int(m[1]), 0
            continue
        if m := STEP.match(line):
            step, role, title = step + 1, m[1], m[2]
            while not title.endswith(":") and index < len(lines) and lines[index].startswith("      ") \
                    and not FIELD.match(lines[index]):
                title += " " + lines[index].strip()
                index += 1
            title = " ".join(title.split()).rstrip(":")
            continue
        if section == 2 and (m := KEY.match(line)):
            data = m[2].split()
            while index < len(lines) and HEX.match(lines[index].strip()):
                data += lines[index].split()
                index += 1
            yield section, 0, "server", "private key", m[1], "".join(data)
            continue
        if section >= 3 and (m := FIELD.match(line)):
            name, count, rest = m[1], int(m[2]), m[3].strip()
            data = [] if rest in ("", "(empty)") else rest.split()
            while len(data) < count:
                data += lines[index].split()
                index += 1
            if len(data) != count or (data and not HEX.match(" ".join(data))):
                raise SystemExit(f"section {section} step {step} {name}: bad octet count")
            yield section, step, role, title, name, "".join(data)


def main():
    source = pathlib.Path(sys.argv[1]).read_text(encoding="ascii")
    output = pathlib.Path(__file__).with_name("trace.tsv")
    body = "".join("\t".join(map(str, row)) + "\n" for row in rows(source))
    if "--check" in sys.argv[2:]:
        if output.read_text(encoding="ascii") != body:
            raise SystemExit("trace.tsv does not match the RFC text")
        print("trace.tsv matches")
    else:
        output.write_text(body, encoding="ascii")
        print(f"wrote {body.count(chr(10))} rows")


if __name__ == "__main__":
    main()
