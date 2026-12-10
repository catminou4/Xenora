#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent sparse-spectrum variable-window XMA2 witness.

Source of syntax and literal codewords: public FFmpeg n7.1
b08d7969c550a804a59511c7b83f2dd8cc0499b8, libavcodec/wmaprodata.h,
wmaprodec.c and wma.c (LGPL-2.1-or-later). The PCM oracle independently
superposes full analytic IMDCT waveforms with asymmetric transition windows.
No FFT or decoder overlap algorithm is involved.
"""
import argparse
import math
import struct

from xma_decode_oracle import OUT, bits, packet

BANDS = {128: 14, 256: 18, 512: 23}
QUANT = 100


def encode_tile(size, first, update, coefficients, varied):
    out = "001"  # no extension or reserved flag, coefficients transmitted
    out += "1" + bits(0, (size // 4).bit_length())  # zero vector groups
    out += bits(QUANT - 90, 6)
    if first:
        out += "00"  # step one
        if varied:
            # 44 in the first band, then 45 in every other band.
            out += "01" + "001" + "1" * (BANDS[size] - 2)
        else:
            out += "1" * BANDS[size]
    elif update:
        # differential scale factor symbol 3: run zero, delta +2.
        out += "1" + "11" + "1" + "01"  # update flag; symbol; sign; EOB
    else:
        out += "0"  # reuse previously transmitted factors
    out += "0"  # run/level table zero
    cursor = 0
    for index, level in coefficients:
        run = index - cursor
        if run == 0 and abs(level) == 1:
            out += "00"
        else:
            # Table escape 01001010, then 8-bit magnitude, then escaped run.
            out += "01001010" + "0" + bits(abs(level), 8)
            if run == 0:
                out += "0"
            elif run <= 4:
                out += "10" + bits(run - 1, 2)
            else:
                out += "110" + bits(run - 4, size.bit_length() - 1)
        out += bits(int(level > 0), 1)
        cursor = index + 1
    return out + "0101011"


def encoded_frame(tiles, more):
    out = "1"
    begin = 0
    for size, _, _, _, _ in tiles:
        if begin != 384:
            out += {512: "0", 256: "10", 128: "11"}[size]
        begin += size
    assert begin == 512
    out += "00000000" + "0"
    for size, first, update, coefficients, varied in tiles:
        out += encode_tile(size, first, update, coefficients, varied)
    out += "0" + bits(int(more), 1)
    return bits(len(out) + 15, 15) + out


def pcm_reference(blocks):
    """Sum the original full basis waveforms under unequal sine windows."""
    output = [0.0] * (sum(size for size, _ in blocks))
    center = 256
    for index, (size, spectrum) in enumerate(blocks):
        previous = blocks[index - 1][0] if index else 512
        following = blocks[index + 1][0] if index + 1 < len(blocks) else 512
        rise = min(previous, size)
        fall = min(following, size)
        arrival = center - rise // 2
        departure = center + size - fall // 2
        end = departure + fall
        for t in range(max(arrival, 0), min(end, len(output))):
            if t < arrival + rise:
                weight = math.sin(math.pi * (t - arrival + 0.5) / (2 * rise))
            elif t >= departure:
                weight = math.cos(math.pi * (t - departure + 0.5) / (2 * fall))
            else:
                weight = 1.0
            n = t - (center - size // 2)
            wave = sum(
                magnitude * math.cos(math.pi / size * (n + 0.5 + size / 2) * (k + 0.5))
                for k, magnitude in spectrum
            )
            output[t] -= (2.0 / (size * 32768.0)) * wave * weight
        center += size
    return struct.pack(f"<{len(output)}f", *output)


def generate():
    # Explicit two-band first tile, 512 -> 128 -> 256 -> 128 -> 512.
    # Frame-local scale factors are resampled and then updated by +2.
    tiles = [
        [(512, True, False, [(0, 1), (4, -3)], True)],
        [(128, True, False, [(0, -1)], True),
         (128, False, True, [(0, 2)], False),
         (256, False, False, [(0, -1)], False)],
        [(256, True, False, [(0, 1), (18, 2)], False),
         (128, False, False, [(0, -2)], False),
         (128, False, False, [(0, 1)], False)],
        [(512, True, False, [(0, -1)], False)],
    ]
    # Per-bin exponents derived from the explicitly stated quantizer and
    # scale-factor differences. No decoder state is used to derive them.
    spectral = [
        (512, [(0, 1, 99), (4, -3, 100)]),
        (128, [(0, -1, 99)]),
        (128, [(0, 2, 100)]),
        (256, [(0, -1, 100)]),
        (256, [(0, 1, 100), (18, 2, 100)]),
        (128, [(0, -2, 100)]),
        (128, [(0, 1, 100)]),
        (512, [(0, -1, 100)]),
    ]
    blocks = [(size, [(k, level * 10 ** (exponent / 20.0))
                       for k, level, exponent in values]) for size, values in spectral]
    frames = [encoded_frame(tile, index + 1 < len(tiles)) for index, tile in enumerate(tiles)]
    # Explicit vector count one: vec4 escape, vec2 escape, vec1 escape
    # for magnitude 100+1 in bin zero, then vec1 zero and vec2 zeros.
    # A lower quantizer keeps the resulting PCM within [-1, 1].
    body = "10" + "00000000" + "0" + "001" + "1" + bits(1, 8)
    body += bits((-10) & 0x3f, 6) + "00" + "1" * BANDS[512]
    body += "0" + "0" + "001" + "10110" + "0" + bits(1, 8)
    body += "0011010" + "1010101" + "1" + "0101011" + "00"
    escaped = bits(15 + len(body), 15) + body
    return {"transitions.xma": packet(frames, 0),
            "transitions.f32": pcm_reference(blocks),
            "vector-escape.xma": packet([escaped], 0),
            "vector-escape.f32": pcm_reference([(512, [(0, 101 * 10 ** 4)])])}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for name, data in generate().items():
        path = OUT / name
        if args.check:
            if path.read_bytes() != data:
                raise SystemExit(f"fixture differs: {path}")
        else:
            path.write_bytes(data)


if __name__ == "__main__":
    main()
