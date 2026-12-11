#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Original synthetic XMA2 encoder and analytic PCM oracle.

Format facts: FFmpeg n7.1, commit b08d7969c550a804a59511c7b83f2dd8cc0499b8,
libavcodec/wmaprodec.c and wmaprodata.h (LGPL-2.1-or-later).
The selected literal Huffman codes and number of bands are format facts
derived from the published tables, not copied decoder code. The independent
reference evaluates the definition of the inverse MDCT in double precision
for single-frequency spectra, then superposes sine-windowed blocks.

The first raw frame includes the start-up overlap against silence. This
tests the individual frame decoder; container-level sample trimming is a
separate concern. No Xbox or Windows results are claimed.
"""

import argparse
import math
from pathlib import Path
import struct

N = 512
# At 48 kHz, the 512-sample tile has 23 distinct, rounded critical bands.
BANDS = 23
QUANT = 100
GAIN = 2.0 * 10.0 ** (QUANT / 20.0) / (N * 32768.0)
OUT = Path(__file__).resolve().parent / "xma_vectors"


def bits(number, width):
    assert 0 <= number < (1 << width)
    return format(number, f"0{width}b")


def packed(bit_string):
    aligned = bit_string + "0" * (-len(bit_string) % 8)
    return bytes(int(aligned[i:i + 8], 2) for i in range(0, len(aligned), 8))


def frame(levels, more, coupled=False, vector=False):
    """Encode only DC-like coefficient index zero, or an all-zero frame."""
    stereo = len(levels) == 2
    body = "10"  # common tile layout, largest tile
    if stereo:
        body += "0"  # no postprocessing matrix
    body += "00000000" + "0"  # DRC value and no trim
    body += "00"  # extended header absent, reserved bit clear
    if stereo:
        body += "001" if coupled else "010"
    body += "".join(bits(int(level != 0), 1) for level in levels)
    if any(levels):
        body += "1"  # explicit vector count
        body += bits(int(vector), 8) * len(levels)  # groups of four vector coefficients
        body += bits(QUANT - 90, 6)
        if stereo:
            body += "00000"  # zero modifiers for both channels
        body += ("00" + "1" * BANDS) * len(levels)
        for level in levels:
            if level == 0:
                continue
            assert abs(level) in (1, 2)
            # Coefficient table zero: run 0, level 1 or 2, then end of block.
            if vector:
                assert abs(level) == 1
                # vec4 packed value 0x0100: coefficient at index 1.
                body += "0101111"  # table zero selector followed by code 101111
            else:
                body += "0" + ("00" if abs(level) == 1 else "1110")
            body += "1" if level > 0 else "0"
            body += "0101011"
    body += "0" + bits(int(more), 1)  # fill bit and frame trailer
    return bits(15 + len(body), 15) + body


def packet(frames, skip):
    payload = "".join(frames)
    header = bits(len(frames), 6) + "0" * 18 + bits(skip, 8)
    return packed((header + payload).ljust(2048 * 8, "0"))


def crossing_packets(frames):
    """Independent packet encoder for a continuous stream spanning packets."""
    capacity = 2048 * 8 - 32
    starts = []
    payload = ""
    for data in frames:
        starts.append((len(payload), len(data)))
        payload += data
    result = []
    for base in range(0, len(payload), capacity):
        end = base + capacity
        begins = sum(base <= start < end for start, _ in starts)
        continuation = sum(min(start + length, end) - base
                           for start, length in starts if start < base < start + length)
        header = bits(begins, 6) + bits(continuation, 15) + "000" + "00000000"
        result.append(packed(header + payload[base:end].ljust(capacity, "0")))
    return b"".join(result)


def raw_block(level, coefficient):
    """Unwindowed inverse MDCT, extended to the full 2N interval.

    The XMA2 reader uses the positive reversed DCT-IV convention for the
    middle N values, equivalent to a negative cosine in the full interval.
    """
    return [
        -GAIN * level * math.cos(math.pi / N * (i + 0.5 + N / 2) * (coefficient + 0.5))
        for i in range(2 * N)
    ]


def oracle(frames, coupled, vector):
    channels = len(frames[0])
    tail = [[0.0] * N for _ in range(channels)]
    result = []
    for levels in frames:
        if coupled:
            left, right = levels
            levels = (left - right, left + right)
        windows = [
            [sample * math.sin(math.pi / (2 * N) * (i + 0.5))
             for i, sample in enumerate(raw_block(level, int(vector)))]
            for level in levels
        ]
        result.extend(
            tail[c][i] + windows[c][i]
            for i in range(N)
            for c in range(channels)
        )
        tail = [window[N:] for window in windows]
    return result


def encode_case(streams, coupled=False, vector=False):
    """Every stream has one packet; packets form one interleaved extent."""
    packets = []
    output = []
    for i, frames in enumerate(streams):
        packets.append(packet([
            frame(levels, j < len(frames) - 1, coupled, vector)
            for j, levels in enumerate(frames)
        ], len(streams) - 1))
        output.append(oracle(frames, coupled, vector))
    frames_count = len(streams[0]) * N
    channels = [len(s[0]) for s in streams]
    pcm = []
    for i in range(frames_count):
        for c, samples in zip(channels, output):
            pcm.extend(samples[i * c:(i + 1) * c])
    return b"".join(packets), struct.pack(f"<{len(pcm)}f", *pcm)


def playback_region(pcm, begin, length, loop_begin, loop_length, repeats, limit=None):
    """Reference decoded-sample coordinates, with a finite horizon for 255."""
    if repeats == 255 and limit is None:
        raise ValueError("infinite loop needs an observation horizon")
    cursor = begin
    end = begin + length
    loop_end = loop_begin + loop_length
    output = []
    while cursor < end and (limit is None or len(output) < limit):
        output.append(pcm[cursor])
        cursor += 1
        if repeats and cursor == loop_end:
            cursor = loop_begin
            if repeats != 255:
                repeats -= 1
    return struct.pack(f"<{len(output)}f", *output)


def fixtures():
    cases = {
        "mono": [[(1,), (-2,), (0,)]],
        "vector": [[(1,), (-1,), (0,)]],
        "stereo": [[(1, -2), (2, 1), (0, 0)]],
        "coupled": [[(1, -2), (2, 1), (0, 0)]],
        "surround": [[(1, -1), (2, 1), (0, 0)],
                     [(2, -2), (-1, 2), (0, 0)],
                     [(-1, 2), (1, -2), (0, 0)]],
    }
    result = {}
    for name, streams in cases.items():
        packets, pcm = encode_case(streams, name == "coupled", name == "vector")
        result[name + ".xma"] = packets
        result[name + ".f32"] = pcm
    mono_pcm = struct.unpack(f"<{len(result['mono.f32']) // 4}f", result["mono.f32"])[N:]
    result["loop-finite.f32"] = playback_region(mono_pcm, 64, 800, 128, 80, 1)
    result["loop-infinite.f32"] = playback_region(mono_pcm, 0, 1024, 128, 128, 255, 800)
    # The common tile header encodes two 256-sample tiles using 10 each.
    # Each tile has no extension, reserved bit or coefficients.
    body = "1" + "10" + "10" + "00000000" + "0" + "000" * 2 + "00"
    silence = bits(15 + len(body), 15) + body
    result["split-silence.xma"] = packet([silence], 0)
    # The first mono frame's extended-header fill is semantically unused.
    # Insert 16,500 zero bits to force a real codec frame to continue in the
    # next packet. The analytic PCM is exactly the existing mono vector.
    first = frame((1,), True)
    body = first[15:]
    assert body[11] == "0"  # subframe extended-header-present bit
    fill = "1" + "00" + bits(15, 4) + bits(16499, 15) + "0" * 16500
    body = body[:11] + fill + body[12:]
    extended = bits(15 + len(body), 15) + body
    result["fragment-crossing.xma"] = crossing_packets([
        extended, frame((-2,), True), frame((0,), False)])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    OUT.mkdir(exist_ok=True)
    # The companion modules use the same independent packet-writing helpers
    # for variable transitions and the generic profile. One invocation
    # generates or checks every committed compressed/PCM vector.
    from xma_transition_oracle import generate as transitions
    from wmapro_rotation_oracle import generate as rotation
    from wmapro_extended_oracle import generate as extended
    from xma_tone_oracle import generate as tones
    all_fixtures = fixtures()
    all_fixtures.update(transitions())
    all_fixtures.update(extended())
    all_fixtures.update(tones())
    for size in (1024, 2048):
        raw, pcm = rotation(size)
        all_fixtures[f"rotation-{size}.wma"] = raw
        all_fixtures[f"rotation-{size}.f32"] = pcm
    for name, content in all_fixtures.items():
        path = OUT / name
        if args.check:
            if path.read_bytes() != content:
                raise SystemExit(f"fixture differs: {path}")
        else:
            path.write_bytes(content)


if __name__ == "__main__":
    main()
