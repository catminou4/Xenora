#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Generate original, small GIF and TIFF guest inputs from public layouts."""
from pathlib import Path
import argparse
import struct


def gif() -> bytes:
    # Four-entry global table: black, red, green, blue. The second frame
    # is interlaced in GIF row order 0, 2, 1, 3 for a four-row image.
    result = bytearray(b"GIF89a" + struct.pack("<HHBBB", 4, 4, 0x81, 0, 0))
    result.extend(bytes((0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255)))
    frames = ([3] * 16, [1, 1, 2, 2] * 2 + [2, 2, 3, 3] * 2)
    for pixels in frames:
        result.extend(b"\x21\xf9\x04\x04\x01\x00\x00\x00")
        result.extend(b"," + struct.pack("<HHHHB", 0, 0, 4, 4, 0x40))
        # Clear before each literal keeps every code exactly three bits.
        # It does not rely on a shared LZW implementation.
        ordered = [pixels[y * 4 + x] for y in (0, 2, 1, 3) for x in range(4)]
        codes = [code for pixel in ordered for code in (4, pixel)] + [5]
        bits = sum(code << (3 * i) for i, code in enumerate(codes))
        block = bits.to_bytes((len(codes) * 3 + 7) // 8, "little")
        result.extend(bytes((2, len(block))) + block + b"\0")
    result.extend(b";")
    return bytes(result)


def tiff(cyclic: bool = False) -> bytes:
    # Big endian, one PackBits strip. Two RGB pixels per row, no alpha.
    entries = [(256, 3, 1, 2), (257, 3, 1, 2), (258, 3, 3, 0),
               (259, 3, 1, 32773), (262, 3, 1, 2), (273, 4, 1, 0),
               (277, 3, 1, 3), (278, 4, 1, 2), (279, 4, 1, 13),
               (284, 3, 1, 1)]
    bits_at = 8 + 2 + len(entries) * 12 + 4
    pixels_at = bits_at + 6
    result = bytearray(b"MM\x00\x2a" + struct.pack(">I", 8))
    result.extend(struct.pack(">H", len(entries)))
    for tag, kind, count, value in entries:
        result.extend(struct.pack(">HHI", tag, kind, count))
        if tag == 258:
            value = bits_at
        elif tag == 273:
            value = pixels_at
        result.extend(struct.pack(">HH", value, 0) if kind == 3 and count == 1
                      else struct.pack(">I", value))
    result.extend(struct.pack(">IHHH", 8 if cyclic else 0, 8, 8, 8))
    # Literal packet of 12 RGB bytes.
    result.extend(bytes((11, 255, 255, 0, 0, 255, 255, 255, 0, 255, 0, 0, 0)))
    return bytes(result)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = gif()
    # First subblock begins after the header, palette, GCE and image record.
    # Replace its literal sequence with one that has no end-of-information code.
    broken = bytearray(data)
    first_block_length = 13 + 12 + 8 + 10 + 1
    broken[first_block_length + 1:first_block_length + 1 + broken[first_block_length]] = (
        b"\x00" * broken[first_block_length])
    for name, payload in {"animation.gif": data, "broken.gif": bytes(broken),
                          "image.tif": tiff(), "cyclic.tif": tiff(True)}.items():
        path = Path(__file__).with_name(name)
        if args.check:
            if path.read_bytes() != payload:
                raise SystemExit(f"Different generated input: {path}")
        else:
            path.write_bytes(payload)


if __name__ == "__main__":
    main()
