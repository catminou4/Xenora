#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent WMA Pro 3-channel rotation vectors from public format reading.

FFmpeg n7.1 b08d7969c550a804a59511c7b83f2dd8cc0499b8,
libavcodec/wmaprodec.c, wmaprodata.h, wma_common.c (LGPL-2.1-or-later).
The three specified angles are chosen so only channels zero and two rotate;
the expected result is evaluated from the closed-form matrix, not any decoder.
"""
import argparse
import math
import struct

from xma_decode_oracle import OUT, bits, packed


def generate(size):
    # Flags select 1024 or 2048 samples, no tile partition field or DRC.
    # First two bits: absent postprocessing and trimming.
    body = "00" + "00"  # no extended or reserved subframe flags
    body += "0" + "111" + "11"  # transform header, all 3, explicit matrix
    body += "".join(bits(n, 6) for n in (32, 16, 32))
    body += "111" + "1"  # all positive diagonals, every band enabled
    body += "111" + "1"  # all coefficients transmitted, explicit vector count
    body += bits(0, (size // 4).bit_length()) * 3
    body += bits(10, 6) + "000000"  # quantizer +10, no channel modifiers
    body += ("00" + "1" * 26) * 3  # 26 bands at 48 kHz, flat unit-step factors
    for code, sign in [("00", "1"), ("1110", "1"), ("00", "0")]:
        body += "0" + code + sign + "0101011"
    body += "00"
    raw = packed(bits(15 + len(body), 15) + body)

    # Rotation by pi/4 of the first and third basis vectors; channel one
    # unchanged. Input spectral magnitudes [1, 2, -1] give [sqrt(2), 2, 0].
    levels = (math.sqrt(2), 2.0, 0.0)
    signal = []
    for i in range(size):
        scalar = (-2.0 * 10 ** 5 / (size * 32768.0)
                  * math.cos(math.pi / size * (i + 0.5 + size / 2) * 0.5)
                  * math.sin(math.pi / (2 * size) * (i + 0.5)))
        signal.extend(scalar * level for level in levels)
    return raw, struct.pack(f"<{len(signal)}f", *signal)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for size in (1024, 2048):
        raw, pcm = generate(size)
        for extension, data in (("wma", raw), ("f32", pcm)):
            path = OUT / f"rotation-{size}.{extension}"
            if args.check:
                if path.read_bytes() != data:
                    raise SystemExit(f"fixture differs: {path}")
            else:
                path.write_bytes(data)


if __name__ == "__main__":
    main()
