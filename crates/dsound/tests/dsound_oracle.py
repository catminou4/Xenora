#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent numerical vectors for the bounded synthetic audio contract.

Calculations use public attenuation units, physical radial Doppler, the
specified center-frequency EQ gain and geometric echo recurrence. No Rust
source, binary, host audio hardware or Windows DMO output is used.
"""

import argparse
from pathlib import Path
import math
import struct


def attenuation(hundredths):
    return 0.0 if hundredths == -10000 else 10 ** (hundredths / 2000)


def vectors():
    rows = []

    def row(key, values):
        rows.append(key + " " + " ".join(format(x, ".12g") for x in values))

    for volume, pan in [(0, 0), (-2000, 2000), (-600, -1200), (-10000, 0), (0, 10000)]:
        gain = 0.5 * attenuation(volume)
        row("gain", [volume, pan, gain * attenuation(-max(0, pan)), gain * attenuation(min(0, pan))])

    # A write at the final PCM16 frame wraps onto the first frame.
    raw = bytearray(struct.pack("<4h", 0, 0, 0, 0))
    for index, value in enumerate(struct.pack("<2h", 16384, -16384)):
        raw[(6 + index) % len(raw)] = value
    row("ring", [value / 32768 for value in struct.unpack("<4h", raw)])

    # Source at two metres, facing directly away: inverse-distance factor 1/2
    # and a -20 dB outside-cone factor. Approaching at 30 metres/second.
    ratio = 343 / (343 - 30)
    gain = (1 / 2) * attenuation(-2000)
    row("spatial", [i * ratio / 64 * gain for i in range(8)])
    row("doppler", [ratio])

    # An impulse of 1/2 with a 1 ms left, 2 ms right delay and feedback 1/2.
    # Each echo is the original impulse times a geometric power of feedback.
    row("echo", [0.5 * 0.5**n for n in range(3)])
    # At the center frequency the specified parametric gain is in decibels.
    row("eq", [1000, 12, 6, 10 ** (6 / 20)])

    # Build a WAVE RIFF body with an odd sized chunk and byte padding.
    def chunk(tag, payload):
        return tag + struct.pack("<I", len(payload)) + payload + bytes(len(payload) % 2)

    riff = chunk(b"RIFF", b"WAVE" + chunk(b"JUNK", b"x") + chunk(b"data", b"yz"))
    rows.append("riff " + riff.hex())
    row("riff_offsets", [8, 12, 20, 21, 22, 30, 32])
    return "\n".join(rows) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    path = Path(__file__).with_name("dsound-oracle.txt")
    expected = vectors()
    if args.check:
        if path.read_text() != expected:
            raise SystemExit("DirectSound oracle vectors differ")
        print("DirectSound oracle vectors match")
    else:
        path.write_text(expected)


if __name__ == "__main__":
    main()
