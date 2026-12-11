#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Original sustained sine and swept/multitone XMA2 fixtures.

Uses the public FFmpeg n7.1 format reading (b08d7969c550a804a59511c7b83f2dd8cc0499b8,
libavcodec/wmaprodec.c, wmaprodata.h and wma.c, LGPL-2.1-or-later) for the
packet syntax and selected numerical VLC facts. A direct forward MDCT of the
desired PCM is quantized to integers. The independent PCM reference directly
sums complete inverse-transform basis functions with sine windows and overlaps.
No Xbox or Windows encoder, third-party audio, or decoder implementation is used.
"""
import argparse
import math
from pathlib import Path
import struct

N = 512
RATE = 48000
FRAMES = 24
GAIN = 100
PAYLOAD = 2048 * 8 - 32
OUT = Path(__file__).resolve().parent / "xma_vectors"


def bits(number, width):
    assert 0 <= number < (1 << width)
    return format(number, f"0{width}b")


def packed(bit_string):
    aligned = bit_string + "0" * (-len(bit_string) % 8)
    return bytes(int(aligned[i:i + 8], 2) for i in range(0, len(aligned), 8))


def encode_coefficients(spectrum):
    stream = "0"  # coefficient table zero
    cursor = 0
    for index, value in enumerate(spectrum):
        if not value:
            continue
        run = index - cursor
        magnitude = abs(value)
        if run == 0 and magnitude == 1:
            stream += "00"
        elif run == 0 and magnitude == 2:
            stream += "1110"
        else:
            # Public table0 escape and prefix-coded uncompressed magnitude.
            stream += "01001010"
            if magnitude < 256:
                stream += "0" + bits(magnitude, 8)
            elif magnitude < 65536:
                stream += "10" + bits(magnitude, 16)
            else:
                stream += "110" + bits(magnitude, 24)
            if run == 0:
                stream += "0"
            elif run <= 4:
                stream += "10" + bits(run - 1, 2)
            else:
                stream += "110" + bits(run - 4, 9)
        stream += bits(int(value > 0), 1)
        cursor = index + 1
    # EOB can be omitted if the final coefficient ends the block exactly.
    if cursor < N:
        stream += "0101011"
    return stream


def frame(spectrum):
    body = "10" + "00000000" + "0"  # common full-size tile, no DRC/trim
    body += "001" + "1" + "00000000"  # spectral values, no vector groups
    # 90 - 32 - 18 = 40; gain 10^(40/20) = 100.
    body += "100000" + bits(18, 5)
    body += "00" + "1" * 23  # flat scale factors, 23 bands at 48kHz
    body += encode_coefficients(spectrum)
    body += "00"  # fill bit and placeholder terminal marker
    return bits(15 + len(body), 15) + body


def packetize(frames):
    starts = []
    ends = []
    position = 0
    for f in frames:
        starts.append(position)
        position += len(f)
        ends.append(position)
    # A frame followed by more frame data in the packet has a set trailer.
    payload = "".join(
        f[:-1] + bits(int(i + 1 < len(frames) and ends[i] % PAYLOAD != 0), 1)
        for i, f in enumerate(frames)
    )
    packets = []
    continued = 0
    for start in range(0, len(payload), PAYLOAD):
        count = sum(start <= index < start + PAYLOAD for index in starts)
        remaining = next((end - start for begin, end in zip(starts, ends)
                          if begin < start < end), 0)
        continuation = min(remaining, PAYLOAD)
        continued += int(continuation != 0)
        header = bits(count, 6) + bits(continuation, 15) + "000" + "00000000"
        packets.append(packed(header + payload[start:start + PAYLOAD].ljust(PAYLOAD, "0")))
    assert len(packets) > 1 and continued > 0
    return b"".join(packets), continued


def synthesize(signal, basis, window):
    exact = [0.0] * ((FRAMES + 1) * N)
    frames = []
    for frame_index in range(FRAMES):
        base = frame_index * N
        weighted = [value * w for value, w in zip(signal[base:base + 2 * N], window)]
        # Forward MDCT uses the opposite sign to the conventional full
        # cosine basis in this WMA Pro representation. The PCM is normalized
        # by 32768 in the inverse and the analysis has no 2/N factor.
        spectrum = [
            round(-32768.0 * sum(x * c for x, c in zip(weighted, wave)) / GAIN)
            for wave in basis
        ]
        frames.append(frame(spectrum))
        for coefficient, wave in zip(spectrum, basis):
            if coefficient:
                scale = -2.0 * coefficient * GAIN / (N * 32768.0)
                for i, cosine in enumerate(wave):
                    exact[base + i] += scale * cosine * window[i]
    return frames, exact[:FRAMES * N]


def measure(reference, target):
    wanted = target[N:]
    output = reference[N:]
    energy = sum(x * x for x in wanted)
    error = sum((a - b) ** 2 for a, b in zip(output, wanted))
    return 10.0 * math.log10(energy / error)


def generate():
    basis = [
        [math.cos(math.pi / N * (i + 0.5 + N / 2) * (k + 0.5))
         for i in range(2 * N)]
        for k in range(N)
    ]
    window = [math.sin(math.pi * (i + 0.5) / (2 * N)) for i in range(2 * N)]
    duration = (FRAMES + 1) * N / RATE
    t = [i / RATE for i in range((FRAMES + 1) * N)]
    targets = {
        "sustained-sine": [0.22 * math.sin(2 * math.pi * 997 * x) for x in t],
        "swept-multitone": [
            0.18 * math.sin(2 * math.pi * (350 * x + 0.5 * (6800 - 350) / duration * x * x))
            + 0.07 * math.sin(2 * math.pi * 2140 * x)
            for x in t
        ],
    }
    products = {}
    for name, signal in targets.items():
        frames, exact = synthesize(signal, basis, window)
        target = signal[:FRAMES * N]
        snr = measure(exact, target)
        assert snr > 40.0
        encoded, continued = packetize(frames)
        print(f"{name}: {len(encoded) // 2048} packets, {continued} continuations, "
              f"quantized reference SNR {snr:.2f} dB")
        products[name + ".xma"] = encoded
        products[name + ".f32"] = struct.pack(f"<{len(exact)}f", *exact)
        products[name + "-target.f32"] = struct.pack(f"<{len(target)}f", *target)
    return products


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
