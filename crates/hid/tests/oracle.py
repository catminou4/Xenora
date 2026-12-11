#!/usr/bin/env python3
"""Independent HID bit packing vectors, using integer masks and byte conversion."""

from pathlib import Path
import argparse
import random


def vectors():
    rng = random.Random(0x484944)
    lines = []
    for width in range(1, 33):
        for offset in range(8, 16):
            for value in (0, (1 << width) - 1, rng.getrandbits(width)):
                initial = rng.getrandbits(64)
                mask = ((1 << width) - 1) << offset
                updated = (initial & ~mask) | (value << offset)
                lines.append(
                    f"{offset} {width} {value} "
                    f"{initial.to_bytes(8, 'little').hex()} "
                    f"{updated.to_bytes(8, 'little').hex()}\n"
                )
    return "".join(lines)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    path = Path(__file__).with_name("bit_vectors.txt")
    expected = vectors()
    if args.check:
        if path.read_text() != expected:
            raise SystemExit("bit vector mismatch")
    else:
        path.write_text(expected)
