#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Write original baseline JPEGs with known coefficients (ITU-T T.81)."""

import argparse
import math
from pathlib import Path
import struct


def segment(marker, payload):
    return b"\xff" + bytes([marker]) + struct.pack(">H", 2 + len(payload)) + payload


def magnitude(value):
    size = abs(value).bit_length()
    bits = value if value >= 0 else value + (1 << size) - 1
    return size, f"{bits:0{size}b}" if size else ""


def entropy(bits):
    bits += "1" * (-len(bits) % 8)
    return bytes(int(bits[index:index+8], 2) for index in range(0, len(bits), 8)).replace(
        b"\xff", b"\xff\x00"
    )


def jpeg(width, height, sampling, mcus, restart=0, wide_quant=False):
    # Twelve DC categories use codes 0000–1011, AC EOB uses 00.
    # AC (run=0, size=5) uses 01; coefficient 16 is at the first AC position.
    dc = bytes([0, 0, 0, 12] + [0] * 12 + list(range(12)))
    ac = bytes([0, 2] + [0] * 14 + [0, 5])
    components = len(sampling)
    quant = bytes([0x10 if wide_quant else 0]) + (
        struct.pack(">64H", *([1] * 64)) if wide_quant else bytes([1] * 64)
    )
    frame = struct.pack(">BHHB", 8, height, width, components)
    for index, (horizontal, vertical) in enumerate(sampling, 1):
        frame += bytes([index, horizontal * 16 + vertical, 0])
    scan = bytes([components]) + b"".join(bytes([index, 0]) for index in range(1, components + 1)) + bytes([0, 63, 0])
    result = b"\xff\xd8" + segment(0xdb, quant) + segment(0xc0, frame)
    result += segment(0xc4, bytes([0]) + dc + bytes([0x10]) + ac)
    if restart:
        result += segment(0xdd, struct.pack(">H", restart))
    result += segment(0xda, scan)
    predictors = [0] * components
    bits = ""
    for mcu_number, mcu in enumerate(mcus):
        if restart and mcu_number and mcu_number % restart == 0:
            result += entropy(bits) + bytes([0xff, 0xd0 + (mcu_number // restart - 1) % 8])
            bits = ""
            predictors = [0] * components
        for index, blocks in enumerate(mcu):
            for dc_value, first_ac in blocks:
                size, extra = magnitude(dc_value - predictors[index])
                predictors[index] = dc_value
                bits += f"{size:04b}" + extra
                if first_ac:
                    size, extra = magnitude(first_ac)
                    assert size == 5
                    bits += "01" + extra
                bits += "00"
    return result + entropy(bits) + b"\xff\xd9"


def block(sample, ac=0):
    return ((sample - 128) * 8, ac)


def color(y_values, cb=128, cr=128):
    return ([block(y) for y in y_values], [block(cb)], [block(cr)])


def pixel(y, cb=128, cr=128):
    values = (y + 1.402 * (cr - 128),
              y - 0.344136 * (cb - 128) - 0.714136 * (cr - 128),
              y + 1.772 * (cb - 128))
    return bytes([*(max(0, min(255, math.floor(value + 0.5))) for value in values), 255])


def rgba(width, height, sample):
    return b"".join(sample(x, y) for y in range(height) for x in range(width))


def vectors():
    yield "restart420", jpeg(32, 16, [(2, 2), (1, 1), (1, 1)], [
        color([80] * 4), color([176] * 4)
    ], restart=1), rgba(32, 16, lambda x, y: pixel(80 if x < 16 else 176))

    # Odd dimensions exercise block cropping; four independently colored blocks.
    yield "color444", jpeg(9, 9, [(1, 1)] * 3, [
        color([100], 148, 112), color([140], 128, 148),
        color([80], 108, 128), color([220], 128, 128)
    ]), rgba(9, 9, lambda x, y: pixel(*[
        (100, 148, 112), (140, 128, 148), (80, 108, 128), (220, 128, 128)
    ][2 * (y // 8) + (x // 8)]))

    # Each MCU contains two luminance blocks sharing non-neutral chroma.
    yield "color422", jpeg(19, 8, [(2, 1), (1, 1), (1, 1)], [
        color([100, 150], 148, 112), color([70, 220], 108, 144)
    ]), rgba(19, 8, lambda x, y: pixel(*[
        (100, 148, 112), (150, 148, 112), (70, 108, 144)
    ][x // 8]))

    # Use the analytic one-frequency cosine with a negative AC coefficient.
    yield "gray16quant", jpeg(8, 8, [(1, 1)], [([block(128, -16)],)],
                            wide_quant=True), rgba(8, 8, lambda x, y: pixel(
        math.floor(128 - 16 * math.cos((2*x+1)*math.pi/16) / (4*math.sqrt(2)) + 0.5)
    ))

    # Exercise RST7 -> RST0 wrap, with independent DC predictor reset.
    yield "restartcycle", jpeg(80, 1, [(1, 1)], [
        ([block(20 + 20*i)],) for i in range(10)
    ], restart=1), rgba(80, 1, lambda x, y: pixel(20 + 20*(x//8)))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--output", type=Path,
                        default=Path(__file__).resolve().parent)
    args = parser.parse_args()
    if not args.check:
        args.output.mkdir(parents=True, exist_ok=True)
    for name, encoded, expected in vectors():
        for extension, data in [("jpg", encoded), ("rgba", expected)]:
            path = args.output / f"{name}.{extension}"
            if args.check:
                if not path.is_file() or path.read_bytes() != data:
                    raise SystemExit(f"stale fixture: {path}")
            else:
                path.write_bytes(data)


if __name__ == "__main__":
    main()
