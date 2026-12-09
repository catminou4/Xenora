#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent vectors for the Ogg Vorbis decoder.

This script re-derives every expectation from the published documents, with the
Python standard library only, and writes `tests/vectors/vorbis.txt`. The Rust
unit tests read that file and recompute the same quantities; they never ask this
script for an answer that comes from the Rust code.

Sources used:

* RFC 3533, sections 3 and 6: the page layout, the lacing values, the CRC-32
  polynomial and its initial value.
* Xiph Vorbis I specification, sections 3.2.1 (canonical codewords),
  4.3.1 (lapping window), 4.3.7 (inverse MDCT), 6.2.3 (floor0 LSP curve),
  7.2.4 (floor1 curve) and 10.1 (the floor1 amplitude table).

Run `python3 tests/vorbis_oracle.py` from the crate directory to regenerate the
file. It needs no external tool.
"""

import math
import os

FLOOR1_TABLE = None


def crc32_ogg(page: bytes) -> int:
    """The Ogg CRC-32 of RFC 3533: polynomial 0x04c11db7, init 0, no xorout."""
    crc = 0
    for index, byte in enumerate(page):
        if 22 <= index < 26:
            byte = 0  # the CRC field itself counts as zero
        crc ^= byte << 24
        for _ in range(8):
            if crc & 0x80000000:
                crc = ((crc << 1) ^ 0x04C11DB7) & 0xFFFFFFFF
            else:
                crc = (crc << 1) & 0xFFFFFFFF
    return crc


def canonical_codes(lengths):
    """Assign each entry the lowest free codeword of its length, in order.

    Section 3.2.1: an entry takes the smallest binary value of its length that
    is neither a prefix of, nor prefixed by, an already assigned codeword.
    """
    taken = []  # (value, length) pairs
    codes = []
    for length in lengths:
        code = None
        for value in range(1 << length):
            text = format(value, "0%db" % length)
            if any(
                text.startswith(format(old, "0%db" % old_length))
                or format(old, "0%db" % old_length).startswith(text)
                for old, old_length in taken
            ):
                continue
            code = value
            break
        if code is None:
            raise ValueError("no codeword fits")
        taken.append((code, length))
        codes.append(code)
    return codes


def window_slope(x, n):
    return math.sin(math.pi / 2 * math.sin(math.pi / 2 * (x + 0.5) / n) ** 2)


def lapping_window(short, n, long_block, previous_long, next_long):
    """Section 4.3.1, steps 2 to 8, for the four interesting shapes."""
    window = [0.0] * n
    if long_block and not previous_long:
        left_start, left_end, left_n = n // 4 - short // 4, n // 4 + short // 4, short // 2
    else:
        left_start, left_end, left_n = 0, n // 2, n // 2
    if long_block and not next_long:
        right_start, right_end, right_n = n * 3 // 4 - short // 4, n * 3 // 4 + short // 4, short // 2
    else:
        right_start, right_end, right_n = n // 2, n, n // 2
    for index in range(left_start, left_end):
        window[index] = window_slope(index - left_start, left_n)
    for index in range(left_end, right_start):
        window[index] = 1.0
    for index in range(right_start, right_end):
        window[index] = math.cos(math.pi / 2 * math.sin(math.pi / 2 * (index - right_start + 0.5) / right_n) ** 2)
    return window


def imdct(n, spectrum):
    """Section 4.3.7 with the basis of the MDCT paper: n samples out."""
    half = n // 2
    out = []
    for t in range(n):
        total = 0.0
        for k, value in enumerate(spectrum):
            angle = math.pi / half * (t + 0.5 + half / 2.0) * (k + 0.5)
            total += value * math.cos(angle)
        out.append(total)
    return out


def render_point(x0, y0, x1, y1, x):
    dy = y1 - y0
    adx = x1 - x0
    ady = abs(dy)
    err = ady * (x - x0)
    off = int(err / adx) if adx else 0
    return y0 - off if dy < 0 else y0 + off


def render_line(x0, y0, x1, y1, curve):
    dy = y1 - y0
    adx = x1 - x0
    ady = abs(dy)
    base = int(dy / adx)
    y = y0
    err = 0
    sy = base - 1 if dy < 0 else base + 1
    ady = ady - abs(base) * adx
    curve[x0] = y
    for x in range(x0 + 1, x1):
        err += ady
        if err >= adx:
            err -= adx
            y += sy
        else:
            y += base
        curve[x] = y


def floor1_integer_curve(n, multiplier, x_list, y_list):
    """Section 7.2.4, steps 1 and 2, on integer values."""
    rng = [256, 128, 86, 64][multiplier - 1]
    count = len(x_list)
    final = [0] * count
    step2 = [False] * count
    step2[0] = step2[1] = True
    final[0] = y_list[0]
    final[1] = y_list[1]
    for index in range(2, count):
        target = x_list[index]
        low = max((i for i in range(index) if x_list[i] < target), key=lambda i: x_list[i])
        high = min((i for i in range(index) if x_list[i] > target), key=lambda i: x_list[i])
        predicted = render_point(x_list[low], final[low], x_list[high], final[high], target)
        value = y_list[index]
        high_room = rng - predicted
        low_room = predicted
        room = high_room * 2 if high_room < low_room else low_room * 2
        if value:
            step2[low] = step2[high] = step2[index] = True
            if value >= room:
                if high_room > low_room:
                    final[index] = value - low_room + predicted
                else:
                    final[index] = predicted - value + high_room - 1
            elif value & 1:
                final[index] = predicted - (value + 1) // 2
            else:
                final[index] = predicted + value // 2
        else:
            final[index] = predicted
        final[index] = min(max(final[index], 0), rng - 1)
    order = sorted(range(count), key=lambda i: x_list[i])
    curve = [0] * n
    last_x, last_y = 0, final[order[0]] * multiplier
    high_x, high_y = 0, last_y
    for index in order[1:]:
        if not step2[index]:
            continue
        y = final[index] * multiplier
        x = x_list[index]
        render_line(last_x, last_y, x, y, curve)
        last_x, last_y, high_x, high_y = x, y, x, y
    if high_x < n:
        render_line(high_x, high_y, n, high_y, curve)
    return curve


def bark(x):
    """Section 6.2.3: the Bark scale used by the floor0 map."""
    return 13.1 * math.atan(0.00074 * x) + 2.24 * math.atan(0.0000000185 * x * x) + 0.0001 * x


def floor0_curve(order, rate, bark_map_size, amplitude_bits, amplitude_offset, amplitude, coefficients, n):
    """Section 6.2.3: the LSP curve of one floor0 packet."""
    if amplitude == 0 or n == 0:
        return [0.0] * n
    scale = 2.0 ** amplitude_bits - 1.0
    peak = amplitude * amplitude_offset / scale - amplitude_offset
    curve = []
    previous = None
    value = 0.0
    for index in range(n):
        position = bark(rate * index / (2.0 * n)) * bark_map_size / bark(0.5 * rate)
        mapped = min(bark_map_size - 1, math.floor(position))
        if mapped != previous:
            omega = math.pi * mapped / bark_map_size
            cosine = math.cos(omega)
            if order % 2:
                p = 1.0 - cosine * cosine
                for j in range((order - 3) // 2 + 1):
                    p *= 4.0 * (math.cos(coefficients[2 * j + 1]) - cosine) ** 2
                q = 0.25
                for j in range((order - 1) // 2 + 1):
                    q *= 4.0 * (math.cos(coefficients[2 * j]) - cosine) ** 2
            else:
                p = (1.0 - cosine) / 2.0
                for j in range(order // 2 - 1):
                    p *= 4.0 * (math.cos(coefficients[2 * j + 1]) - cosine) ** 2
                q = (1.0 + cosine) / 2.0
                for j in range(order // 2):
                    q *= 4.0 * (math.cos(coefficients[2 * j]) - cosine) ** 2
            value = math.exp(0.11512925 * peak / math.sqrt(p + q))
            previous = mapped
        curve.append(value)
    return curve


def main():
    root = os.path.dirname(os.path.abspath(__file__))
    lines = ["# Generated by tests/vorbis_oracle.py from the published documents."]

    # Ogg pages built here, so the CRC expectations come from the polynomial.
    pages = [
        b"OggS" + bytes([0, 2]) + (0).to_bytes(8, "little") + (7).to_bytes(4, "little")
        + (0).to_bytes(4, "little") + b"\0\0\0\0" + bytes([1, 30]) + bytes(range(30)),
        b"OggS" + bytes([0, 0]) + (0xFF).to_bytes(8, "little") + (7).to_bytes(4, "little")
        + (1).to_bytes(4, "little") + b"\0\0\0\0" + bytes([2, 0, 255]) + bytes(range(254)),
        b"OggS" + bytes([0, 4]) + (0).to_bytes(8, "little") + (9).to_bytes(4, "little")
        + (2).to_bytes(4, "little") + b"\0\0\0\0" + bytes([1, 0]) + b"\x00",
    ]
    for page in pages:
        lines.append("# ogg-crc %s %08x" % (page.hex(), crc32_ogg(page)))

    for lengths in ([2, 4, 4, 4, 4, 2, 3, 3], [1, 2, 3, 4, 5, 6, 6], [1], [2, 2, 2, 2]):
        codes = canonical_codes(lengths)
        lines.append("# huffman %s %s" % (",".join(map(str, lengths)), ",".join(map(str, codes))))

    for short, n, long_block, previous_long, next_long in (
        (256, 2048, True, True, True),
        (256, 2048, True, False, True),
        (256, 2048, True, True, False),
        (256, 256, False, False, False),
    ):
        window = lapping_window(short, n, long_block, previous_long, next_long)
        sample = [window[i] for i in range(0, n, max(1, n // 16))]
        flags = int(long_block) << 2 | int(previous_long) << 1 | int(next_long)
        lines.append("# window %d %d %d %s" % (short, n, flags, ",".join("%.9f" % v for v in sample)))

    spectrum = [0.5, -1.25, 0.0, 3.0, -0.5, 0.25, 1.0, -2.0]
    out = imdct(16, spectrum)
    lines.append("# mdct 16 %s %s" % (",".join("%.9f" % v for v in spectrum), ",".join("%.9f" % v for v in out)))

    x_list = [0, 8, 4, 2, 6, 1, 3, 5, 7]
    y_list = [40, 50, 30, 20, 25, 10, 15, 5, 12]
    curve = floor1_integer_curve(8, 1, x_list, y_list)
    lines.append(
        "# floor1 8 1 %s %s %s"
        % (",".join(map(str, x_list)), ",".join(map(str, y_list)), ",".join(map(str, curve)))
    )

    for order in (5, 4):
        coefficients = [0.11, 0.37, 0.62, 0.91, 1.24][:order]
        curve = floor0_curve(order, 44100, 128, 8, 20, 128, coefficients, 64)
        lines.append(
            "# floor0 64 %d 44100 128 8 20 128 %s %s"
            % (
                order,
                ",".join("%.9g" % value for value in coefficients),
                ",".join("%.9g" % value for value in curve),
            )
        )

    path = os.path.join(root, "vectors", "vorbis.txt")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="ascii") as handle:
        handle.write("\n".join(lines) + "\n")
    print("wrote", path)


if __name__ == "__main__":
    main()
