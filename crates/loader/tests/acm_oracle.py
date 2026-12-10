#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Write the G.711 and IMA ADPCM vectors the loader ACM test compares against.

The G.711 tables and the bit order come from ITU-T Recommendation G.711 (1988),
Tables 1a and 2a. The IMA ADPCM step and index tables, the four-byte block
preamble and the nibble order come from the published IMA/DVI ADPCM
description that Microsoft reprinted as the "IMA ADPCM Wave Type" format. This
script derives every value from those sources; it does not run the Rust code.

Run it from the repository root:
``python3 crates/loader/tests/acm_oracle.py``
"""

import math
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "vectors" / "acm_g711.txt"
IMA_OUT = HERE / "vectors" / "acm_ima.txt"


def mulaw_decode(code):
    value = (~code) & 0xFF
    sign = value & 0x80
    exponent = (value >> 4) & 0x07
    mantissa = value & 0x0F
    sample = ((mantissa << 3) + 0x84) << exponent
    sample -= 0x84
    return -sample if sign else sample


def alaw_decode(code):
    value = code ^ 0x55
    sign = value & 0x80
    exponent = (value >> 4) & 0x07
    mantissa = value & 0x0F
    if exponent == 0:
        sample = (mantissa << 4) + 8
    elif exponent == 1:
        sample = ((mantissa << 4) + 8) + 0x100
    else:
        sample = (((mantissa << 4) + 8) + 0x100) << (exponent - 1)
    return sample if sign else -sample


STEP_TABLE = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31,
    34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143,
    157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544,
    598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878,
    2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894,
    6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818,
    18500, 20350, 22385, 24623, 27086, 29794, 32767,
]
INDEX_TABLE = [-1, -1, -1, -1, 2, 4, 6, 8]


def clamp16(value):
    return max(-32768, min(32767, value))


def ima_decode_nibble(predictor, index, nibble):
    step = STEP_TABLE[index]
    diff = step >> 3
    if nibble & 4:
        diff += step
    if nibble & 2:
        diff += step >> 1
    if nibble & 1:
        diff += step >> 2
    predictor = clamp16(predictor - diff if nibble & 8 else predictor + diff)
    index = max(0, min(88, index + INDEX_TABLE[nibble & 7]))
    return predictor, index


def ima_encode_nibble(predictor, index, sample):
    step = STEP_TABLE[index]
    delta = sample - predictor
    nibble = 8 if delta < 0 else 0
    if nibble:
        delta = -delta
    if delta >= step:
        nibble |= 4
        delta -= step
    if delta >= step >> 1:
        nibble |= 2
        delta -= step >> 1
    if delta >= step >> 2:
        nibble |= 1
    predictor, index = ima_decode_nibble(predictor, index, nibble)
    return nibble, predictor, index


def ima_frames(block_align, channels):
    return ((block_align - 4 * channels) * 2 // channels) + 1


def ima_decode_block(block, channels):
    block_align = len(block)
    frames = ima_frames(block_align, channels)
    predictors = []
    indexes = []
    for channel in range(channels):
        at = 4 * channel
        predictors.append(int.from_bytes(block[at : at + 2], "little", signed=True))
        indexes.append(block[at + 2])
    samples = [[predictors[channel]] for channel in range(channels)]
    at = 4 * channels
    group = 4 * channels
    while len(samples[0]) < frames and at + group <= block_align:
        for channel in range(channels):
            for byte in block[at + 4 * channel : at + 4 * channel + 4]:
                for nibble in (byte & 0x0F, byte >> 4):
                    if len(samples[channel]) >= frames:
                        break
                    value, indexes[channel] = ima_decode_nibble(
                        samples[channel][-1], indexes[channel], nibble
                    )
                    samples[channel].append(value)
        at += group
    interleaved = []
    for frame in range(frames):
        for channel in range(channels):
            interleaved.append(samples[channel][frame])
    return interleaved


def ima_encode_block(samples, channels, block_align, start_index=0):
    frames = ima_frames(block_align, channels)
    out = bytearray()
    predictors = []
    indexes = []
    for channel in range(channels):
        predictors.append(samples[channel])
        indexes.append(start_index)
        out += predictors[channel].to_bytes(2, "little", signed=True)
        out += bytes([0, 0])
    group = 0
    while 1 + 8 * group < frames:
        for channel in range(channels):
            for byte_index in range(4):
                byte = 0
                for half in range(2):
                    frame = 1 + 8 * group + 2 * byte_index + half
                    if frame < frames:
                        nibble, predictors[channel], indexes[channel] = ima_encode_nibble(
                            predictors[channel],
                            indexes[channel],
                            samples[frame * channels + channel],
                        )
                        byte |= nibble << (4 * half)
                out.append(byte)
        group += 1
    return bytes(out)


def write_ima():
    channels = 1
    block_align = 256
    frames = ima_frames(block_align, channels)
    source = [int(12000 * math.sin(2 * math.pi * 440 * i / 8000)) for i in range(frames)]
    block = ima_encode_block(source, channels, block_align)
    decoded = ima_decode_block(block, channels)
    # A second block starts from a non-zero step index, so a decoder that
    # ignores the header index cannot agree with both.
    shifted = ima_encode_block(source, channels, block_align, start_index=60)
    shifted_decoded = ima_decode_block(shifted, channels)
    lines = [
        "# Generated by crates/loader/tests/acm_oracle.py from the IMA ADPCM tables.",
        f"frames {frames}",
        f"block-align {block_align}",
        "source " + " ".join(str(value) for value in source),
        "block " + block.hex(),
        "decoded " + " ".join(str(value) for value in decoded),
        "blockshifted " + shifted.hex(),
        "decodedshifted " + " ".join(str(value) for value in shifted_decoded),
    ]
    IMA_OUT.write_text("\n".join(lines) + "\n")
    print(f"wrote {len(block)} IMA bytes and {len(decoded)} samples to {IMA_OUT}")


def main():
    OUT.parent.mkdir(parents=True, exist_ok=True)
    codes = list(range(0, 256, 17)) + [0x00, 0x7F, 0x80, 0xFF]
    lines = [
        "# Generated by crates/loader/tests/acm_oracle.py from the G.711 tables.",
    ]
    for code in codes:
        lines.append(f"mulaw {code} {mulaw_decode(code)}")
    for code in codes:
        lines.append(f"alaw {code} {alaw_decode(code)}")
    OUT.write_text("\n".join(lines) + "\n")
    print(f"wrote {len(codes) * 2} vectors to {OUT}")
    write_ima()


if __name__ == "__main__":
    main()
