#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Generate gzip and zlib vectors with the host zlib, an independent encoder.

Usage: http_vectors.py [--check]
"""
from pathlib import Path
import struct
import sys
import zlib

OUTPUT = Path(__file__).with_name("vectors") / "http.txt"


def lines(count):
    return b"".join(b"line %05d xenora loopback body\n" % i for i in range(count))


def noise(count):
    """A fixed linear congruential sequence: incompressible enough to be stored."""
    state, out = 1, bytearray()
    for _ in range(count):
        state = (state * 1103515245 + 12345) % (1 << 31)
        out.append((state >> 16) & 0xFF)
    return bytes(out)


def raw_deflate(data, level=9, flush_every=0):
    encoder = zlib.compressobj(level, zlib.DEFLATED, -15)
    out = b""
    if flush_every:
        for offset in range(0, len(data), flush_every):
            out += encoder.compress(data[offset:offset + flush_every])
            out += encoder.flush(zlib.Z_FULL_FLUSH)
    else:
        out += encoder.compress(data)
    return out + encoder.flush()


def gzip(data, level=9, flush_every=0, flags=0, extra=b"", name=b"", comment=b""):
    header = struct.pack("<BBBBIBB", 0x1F, 0x8B, 8, flags, 0, 0, 255)
    if flags & 4:
        header += struct.pack("<H", len(extra)) + extra
    if flags & 8:
        header += name + b"\0"
    if flags & 16:
        header += comment + b"\0"
    if flags & 2:
        header += struct.pack("<H", zlib.crc32(header) & 0xFFFF)
    return (header + raw_deflate(data, level, flush_every)
            + struct.pack("<II", zlib.crc32(data), len(data) & 0xFFFFFFFF))


def content():
    greeting = b"hello, hello, hello\n"
    vectors = [
        ("gzip", "greeting", gzip(greeting)),
        ("gzip", "empty", gzip(b"")),
        ("gzip", "lines", gzip(lines(2000))),
        ("gzip", "lines", gzip(lines(2000), flush_every=7000)),
        ("gzip", "noise", gzip(noise(700), level=0)),
        ("gzip", "greeting", gzip(greeting, flags=2 | 4 | 8 | 16, extra=b"ab\2\0cd",
                                  name=b"body.txt", comment=b"synthetic")),
        ("gzip", "twice", gzip(greeting) + gzip(greeting)),
        ("zlib", "greeting", zlib.compress(greeting, 9)),
        ("zlib", "empty", zlib.compress(b"", 9)),
        ("zlib", "lines", zlib.compress(lines(2000), 6)),
        ("zlib", "noise", zlib.compress(noise(700), 0)),
    ]
    return "".join(f"{kind} {plain} {data.hex()}\n" for kind, plain, data in vectors)


if __name__ == "__main__":
    text = content()
    if sys.argv[1:] == ["--check"]:
        if OUTPUT.read_text() != text:
            raise SystemExit(f"{OUTPUT} is out of date")
    else:
        OUTPUT.write_text(text)
