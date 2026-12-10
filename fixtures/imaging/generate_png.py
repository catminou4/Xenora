#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Generate original PNG vectors from independent Python sample data."""
import argparse
import pathlib
import struct
import zlib

ROOT = pathlib.Path(__file__).resolve().parent
SIGNATURE = b"\x89PNG\r\n\x1a\n"
ADAM7 = ((0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4),
         (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2))


def chunk(name, payload):
    return struct.pack(">I", len(payload)) + name + payload + struct.pack(">I", zlib.crc32(name + payload))


def pack_samples(values, depth):
    if depth == 16:
        return struct.pack(f">{len(values)}H", *values)
    if depth == 8:
        return bytes(values)
    packed = bytearray((len(values) * depth + 7) // 8)
    for i, value in enumerate(values):
        packed[i * depth // 8] |= value << (8 - depth - (i * depth % 8))
    return bytes(packed)


def filter_row(current, prior, step, method):
    result = bytearray()
    for i, value in enumerate(current):
        left = current[i - step] if i >= step else 0
        above = prior[i]
        corner = prior[i - step] if i >= step else 0
        closest = min((left, above, corner), key=lambda p: abs(left + above - corner - p))
        predicted = (0, left, above, (left + above) // 2, closest)[method]
        result.append((value - predicted) % 256)
    return bytes([method]) + result


def png(width, height, depth, color, samples, palette=None, transparency=None, adam7=False):
    channels = len(samples[0][0])
    rows = bytearray()
    step = (channels * depth + 7) // 8
    for pass_number, (x0, y0, dx, dy) in enumerate(ADAM7 if adam7 else ((0, 0, 1, 1),)):
        xs = range(x0, width, dx)
        if not xs:
            continue
        prior = bytes((len(xs) * channels * depth + 7) // 8)
        for row_number, y in enumerate(range(y0, height, dy)):
            current = pack_samples([value for x in xs for value in samples[y][x]], depth)
            rows.extend(filter_row(current, prior, step, (pass_number + row_number) % 5))
            prior = current
    data = zlib.compress(rows)
    parts = [SIGNATURE, chunk(b"IHDR", struct.pack(">2I5B", width, height, depth, color, 0, 0, adam7))]
    if palette is not None:
        parts.append(chunk(b"PLTE", palette))
    if transparency is not None:
        parts.append(chunk(b"tRNS", transparency))
    middle = len(data) // 2
    parts += [chunk(b"IDAT", data[:middle]), chunk(b"IDAT", data[middle:]), chunk(b"IEND", b"")]
    return b"".join(parts)


def vectors():
    samples = [[(x * 31, y * 29, (x + y) * 17, (x * 19 + y * 23) % 256) for x in range(8)] for y in range(8)]
    yield "adam7.png", png(8, 8, 8, 6, samples, adam7=True)
    palette = bytes([9, 19, 29, 39, 49, 59, 69, 79, 89, 99, 109, 119])
    for color, depths, channels in [(0, (1, 2, 4, 8, 16), 1), (2, (8, 16), 3), (3, (1, 2, 4, 8), 1), (4, (8, 16), 2), (6, (8, 16), 4)]:
        for depth in depths:
            for interlaced in (False, True):
                bound = min(1 << depth, 4) if color == 3 else 1 << depth
                samples = [[tuple((x * 719 + y * 1151 + c * 3769) % bound for c in range(channels)) for x in range(9)] for y in range(7)]
                plte = palette[:bound * 3] if color == 3 else None
                trns = bytes([0, 128]) if color == 3 else (struct.pack(f">{channels}H", *samples[1][2]) if color in (0, 2) else None)
                suffix = "adam7" if interlaced else "plain"
                yield f"png-{color}-{depth}-{suffix}.png", png(9, 7, depth, color, samples, plte, trns, interlaced)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for filename, data in vectors():
        path = ROOT / filename
        if args.check:
            if path.read_bytes() != data:
                raise SystemExit(f"fixture changed: {filename}")
        else:
            path.write_bytes(data)


if __name__ == "__main__":
    main()
