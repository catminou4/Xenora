#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Original BMP/DDS known-answer vectors from public Microsoft format layouts."""
import argparse
from pathlib import Path
import struct


def bmp(w, h, depth, compression, pixels, palette=b"", masks=b"", header_size=40):
    header = struct.pack("<IiiHHIIiiII", header_size, w, h, 1, depth, compression,
                         len(pixels), 0, 0, len(palette) // 4, 0)
    if header_size > 40:
        header += masks + bytes(header_size - 40 - len(masks))
        masks = b""
    offset = 14 + len(header) + len(masks) + len(palette)
    return struct.pack("<2sIHHI", b"BM", offset + len(pixels), 0, 0, offset) + header + masks + palette + pixels


def dds(w, h, pixels, fourcc=b"DXT1", dxgi=None, pitch=0, masks=None):
    flags = 0x1007 | (8 if pitch else 0x80000)
    if masks is not None:
        pixel_format = struct.pack("<8I", 32, 0x41, 0, 32, *masks)
    else:
        pixel_format = struct.pack("<II4s5I", 32, 4, fourcc, 0, 0, 0, 0, 0)
    header = struct.pack("<7I", 124, flags, h, w, pitch or len(pixels), 0, 0)
    header += bytes(44) + pixel_format + struct.pack("<5I", 0x1000, 0, 0, 0, 0)
    dx10 = struct.pack("<5I", dxgi, 3, 0, 1, 1) if dxgi is not None else b""
    return b"DDS " + header + dx10 + pixels


def bc7_constant(rgba):
    # Mode 6: one subset, seven endpoint bits, independent endpoint p-bits.
    # Equal endpoints with common low bit and zero indices produce exact UNORM8.
    assert len({v & 1 for v in rgba}) == 1
    bits, cursor = 1 << 6, 7
    for value in rgba:
        for _ in range(2):
            bits |= (value >> 1) << cursor
            cursor += 7
    for _ in range(2):
        bits |= (rgba[0] & 1) << cursor
        cursor += 1
    assert cursor == 65
    return bits.to_bytes(16, "little")


def vectors():
    pattern = bytes(v for y in range(8) for x in range(8) for v in (x*32, y*32, 64, 128))
    # Arbitrary masks: red in low byte, alpha in high-order byte.
    yield "bitfields.bmp", bmp(8, -8, 32, 3, pattern, masks=struct.pack(
        "<4I", 0x000000ff, 0x0000ff00, 0x00ff0000, 0xff000000), header_size=108), pattern
    # V5 10:10:10:2 channels, rounded normalized values, alpha = 2/3.
    pixel = (1023 << 0) | (512 << 10) | (256 << 20) | (2 << 30)
    masks = struct.pack("<4I", 0x3ff, 0xffc00, 0x3ff00000, 0xc0000000)
    yield "bitfields-v5.bmp", bmp(1, 1, 32, 3, struct.pack("<I", pixel),
                                   masks=masks, header_size=124), bytes([255,128,64,170])
    # 16-bit masks following the 40-byte header, 5:6:5 RGB.
    yield "bitfields565.bmp", bmp(1, 1, 16, 3, b"\xe0\x07\x00\x00",
                                   masks=struct.pack("<3I", 0xf800, 0x07e0, 0x001f)), bytes([0,255,0,255])

    colors = [(0,0,0,255), (255,0,0,255), (0,255,0,255), (0,0,255,255)]
    palette = bytes(v for r,g,b,_ in colors for v in (b,g,r,0))
    def output(indices):
        return bytes(v for index in indices for v in colors[index])
    # Rows stored bottom-up, DWORD padded, most significant bit/nibble first.
    yield "indexed1.bmp", bmp(3, 2, 1, 0, b"\xa0\x00\x00\x00\x40\x00\x00\x00",
                              palette[:8]), output([0,1,0,1,0,1])
    yield "indexed4.bmp", bmp(3, 2, 4, 0, b"\x32\x10\x00\x00\x12\x30\x00\x00",
                              palette), output([1,2,3,3,2,1])
    yield "indexed8.bmp", bmp(3, 2, 8, 0, bytes([3,2,1,0,1,2,3,0]),
                              palette), output([1,2,3,3,2,1])
    yield "rgb24.bmp", bmp(3, -1, 24, 0, bytes([0,0,255, 0,255,0, 255,0,0, 0,0,0])), output([1,2,3])
    yield "rgb32.bmp", bmp(3, 1, 32, 0, bytes([0,0,255,19, 0,255,0,53, 255,0,0,91])), output([1,2,3])
    # Encoded run, EOL, delta, odd absolute run with padding, EOB.
    runs = bytes([5,1, 0,0, 0,2,1,0, 0,3,2,3,2,0, 0,0, 5,3, 0,1])
    yield "rle8.bmp", bmp(5, 3, 8, 1, runs, palette), output(
        [3]*5 + [0,2,3,2,0] + [1]*5)

    endpoints = [0xf800, 0x07e0, 0x001f, 0xffff]
    blocks = b"".join(struct.pack("<HHI", word, 0, 0) for word in endpoints)
    expected = bytes(v for y in range(8) for x in range(8) for v in
                     [colors[1], colors[2], colors[3], (255,255,255,255)][(y//4)*2+x//4])
    yield "dxt1.dds", dds(8, 8, blocks), expected
    # BC1 endpoint0 <= endpoint1, index3 transparent black.
    yield "dxt1-alpha.dds", dds(3, 2, struct.pack("<HHI", 0, 0xffff, 0xffffffff)), bytes([0,0,0,0])*6
    # BC2/BC3 explicit/interpolated alpha endpoints with constant index 0.
    redblock = struct.pack("<HHI", 0xf800, 0, 0)
    for name, fourcc, alpha_payload, alpha in [
        ("dxt2", b"DXT2", b"\xff"*8, 255),
        ("dxt3", b"DXT3", b"\x88"*8, 136),
        ("dxt4", b"DXT4", bytes([255,0])+bytes(6), 255),
        ("dxt5", b"DXT5", bytes([123,0])+bytes(6), 123),
    ]:
        yield name+".dds", dds(4, 4, alpha_payload+redblock, fourcc=fourcc), bytes([255,0,0,alpha])*16
    color = (18, 70, 242, 128)
    yield "bc7.dds", dds(4, 4, bc7_constant(color), fourcc=b"DX10", dxgi=98), bytes(color)*16
    for name, fmt, encoded, expected in [
        ("bc4", 80, bytes([129,0])+bytes(6), [129,0,0,255]),
        ("bc5", 83, bytes([129,0])+bytes(6)+bytes([65,0])+bytes(6), [129,65,0,255]),
    ]:
        yield name+".dds", dds(4, 4, encoded, fourcc=b"DX10", dxgi=fmt), bytes(expected)*16
    rgba = bytes([17,23,31,128, 90,80,70,255])
    yield "rgba-dx10.dds", dds(2, 1, rgba, fourcc=b"DX10", dxgi=28, pitch=8), rgba
    yield "rgba-legacy.dds", dds(2, 1, rgba, pitch=8,
        masks=[0xff,0xff00,0xff0000,0xff000000]), rgba


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    parser.add_argument("--output", type=Path, default=Path(__file__).resolve().parent)
    args = parser.parse_args()
    if not args.check:
        args.output.mkdir(parents=True, exist_ok=True)
    for name, encoded, expected in vectors():
        for path, data in [(args.output/name, encoded), (args.output/(name+".rgba"), expected)]:
            if args.check:
                if not path.is_file() or path.read_bytes() != data:
                    raise SystemExit(f"stale fixture: {path}")
            else:
                path.write_bytes(data)


if __name__ == "__main__":
    main()
