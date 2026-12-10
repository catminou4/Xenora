#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Assemble the original SM3 pair from Direct3D's public token format."""
import argparse
import struct
from pathlib import Path

HERE = Path(__file__).resolve().parent

# Register token fields (D3DSPR_*) and instruction opcodes (D3DSIO_*).
TEMP, INPUT, CONST, ADDR, OUTPUT, CONSTINT, COLOROUT, SAMPLER = 0, 1, 2, 3, 6, 7, 8, 10
MOV, ADD, MUL, REP, ENDREP, DCL, ABS, MOVA, DEFI, TEXKILL, DSX, DSY, TEXLDL = (
    1, 2, 5, 38, 39, 31, 35, 46, 48, 65, 91, 92, 95
)


def register(kind, index):
    return 0x80000000 | ((kind & 7) << 28) | ((kind & 24) << 8) | index


def dest(kind, index, mask=15):
    return register(kind, index) | (mask << 16)


def source(kind, index, swizzle=0xE4, relative=False):
    return register(kind, index) | (swizzle << 16) | (int(relative) << 13)


def inst(opcode, *operands):
    return [opcode | (len(operands) << 24), *operands]


def declaration(usage, usage_index, kind, register_index):
    return inst(DCL, 0x80000000 | (usage_index << 16) | usage, dest(kind, register_index))


def vertex():
    words = [0xFFFE0300]
    words += declaration(0, 0, INPUT, 0)  # POSITION0, mesh position
    words += declaration(5, 0, INPUT, 1)  # TEXCOORD0, instance offset
    words += declaration(0, 0, OUTPUT, 0)
    words += declaration(5, 0, OUTPUT, 1)  # sample coordinate
    words += declaration(5, 1, OUTPUT, 2)  # clip position for pixel derivatives
    words += inst(MOVA, dest(ADDR, 0, 1), source(CONST, 3, 0))
    # c0[a0.x] is c1 = ones, c0 intentionally contains zeroes.
    words += inst(MOV, dest(TEMP, 0), source(CONST, 0, relative=True), source(ADDR, 0, 0))
    words += inst(ADD, dest(TEMP, 1), source(INPUT, 0), source(INPUT, 1))
    words += inst(MUL, dest(OUTPUT, 0), source(TEMP, 1), source(TEMP, 0))
    words += inst(MOV, dest(OUTPUT, 1), source(CONST, 2))
    words += inst(MOV, dest(OUTPUT, 2), source(TEMP, 1))
    return words + [0xFFFF]


def pixel():
    words = [0xFFFF0300]
    words += declaration(5, 0, INPUT, 0)
    words += declaration(5, 1, INPUT, 1)
    words += inst(DCL, 0x90000000, dest(SAMPLER, 0))  # D3DSTT_2D
    words += inst(DEFI, dest(CONSTINT, 0), 2, 0, 0, 0)
    words += inst(TEXLDL, dest(TEMP, 0), source(INPUT, 0), source(SAMPLER, 0))
    words += inst(REP, source(CONSTINT, 0, 0))
    words += inst(ADD, dest(TEMP, 0), source(TEMP, 0), source(CONST, 0))
    words += inst(ENDREP)
    # For an 8x8 viewport the clip x and y gradients have magnitude 1/4.
    words += inst(DSX, dest(TEMP, 1), source(INPUT, 1))
    words += inst(DSY, dest(TEMP, 2), source(INPUT, 1))
    words += inst(ABS, dest(TEMP, 1), source(TEMP, 1))
    words += inst(ABS, dest(TEMP, 2), source(TEMP, 2))
    words += inst(ADD, dest(TEMP, 4), source(TEMP, 1), source(TEMP, 2))
    # Discard negative clip-x (left half) after derivative evaluation.
    words += inst(MOV, dest(TEMP, 3), source(INPUT, 1, 0))
    words += inst(TEXKILL, dest(TEMP, 3))
    words += inst(MOV, dest(COLOROUT, 0), source(TEMP, 0))
    words += inst(MOV, dest(COLOROUT, 1), source(TEMP, 4))
    return words + [0xFFFF]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for name, words in (("vertex.sm3", vertex()), ("pixel.sm3", pixel())):
        data = struct.pack(f"<{len(words)}I", *words)
        path = HERE / name
        if args.check:
            if path.read_bytes() != data:
                raise SystemExit(f"{name}: bytecode differs")
        else:
            path.write_bytes(data)


if __name__ == "__main__":
    main()
