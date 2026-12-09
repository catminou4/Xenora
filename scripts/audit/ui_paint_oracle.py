#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent oracle for the headless desktop paint path.

This script does not import the Rust crate and does not read its source. It
builds the documented paint scene from the public Microsoft Learn colour and
control rules, the font metrics and character set in
``docs/runtime/desktop-ui.md``, and its own 3x5 glyph table (the docs do not
list per-pixel glyph data), then writes the expected RGBA surface, geometry
and glyph chart as fixtures.

The scene is one 160x96 window with a white client area and four children:

* a static at (8, 8, 60, 9) with the text ``HELLO``;
* a checked button at (8, 24, 48, 20) with the text ``OK``;
* an edit at (8, 52, 120, 20) with the text ``Item`` and bytes 0..2 selected;
* a vertical scrollbar at (136, 8, 16, 80) with range 0..100, page 10 and
  position 50.

Usage:
    python3 scripts/audit/ui_paint_oracle.py --write  # rebuild the fixtures
    python3 scripts/audit/ui_paint_oracle.py --check  # fail on any drift
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "crates" / "ui-controls" / "tests" / "fixtures"
SURFACE_NAME = "paint-scene.rgba"
GEOMETRY_NAME = "paint-scene.json"
FONT_NAME = "font-chart.txt"

WIDTH = 160
HEIGHT = 96

WHITE = (255, 255, 255)
BLACK = (0, 0, 0)
FACE = (240, 240, 240)
SHADOW = (160, 160, 160)
DARK = (105, 105, 105)
TRACK = (227, 227, 227)
HIGHLIGHT = (0, 120, 215)
HIGHLIGHT_TEXT = (255, 255, 255)

CELL_WIDTH = 4
GLYPH_HEIGHT = 5

# The 3x5 font chart from docs/runtime/desktop-ui.md: three columns per
# glyph, bit 0 is the top row. Lower-case letters use the upper-case shape.
FONT = {
    " ": (0x00, 0x00, 0x00),
    "A": (0x1E, 0x05, 0x1E),
    "B": (0x1F, 0x15, 0x0A),
    "C": (0x0E, 0x11, 0x11),
    "D": (0x1F, 0x11, 0x0E),
    "E": (0x1F, 0x15, 0x11),
    "F": (0x1F, 0x05, 0x01),
    "G": (0x0E, 0x11, 0x1D),
    "H": (0x1F, 0x04, 0x1F),
    "I": (0x11, 0x1F, 0x11),
    "J": (0x08, 0x10, 0x0F),
    "K": (0x1F, 0x04, 0x1B),
    "L": (0x1F, 0x10, 0x10),
    "M": (0x1F, 0x06, 0x1F),
    "N": (0x1F, 0x02, 0x1F),
    "O": (0x0E, 0x11, 0x0E),
    "P": (0x1F, 0x05, 0x02),
    "Q": (0x0E, 0x11, 0x1B),
    "R": (0x1F, 0x05, 0x1A),
    "S": (0x06, 0x11, 0x09),
    "T": (0x01, 0x1F, 0x01),
    "U": (0x0F, 0x10, 0x0F),
    "V": (0x07, 0x18, 0x07),
    "W": (0x1F, 0x0C, 0x1F),
    "X": (0x1B, 0x04, 0x1B),
    "Y": (0x03, 0x1C, 0x03),
    "Z": (0x19, 0x15, 0x13),
    "0": (0x1F, 0x0E, 0x1F),
    "1": (0x11, 0x0F, 0x10),
    "2": (0x19, 0x15, 0x13),
    "3": (0x11, 0x15, 0x1B),
    "4": (0x07, 0x04, 0x1F),
    "5": (0x17, 0x15, 0x09),
    "6": (0x1E, 0x15, 0x1D),
    "7": (0x01, 0x1D, 0x03),
    "8": (0x1F, 0x15, 0x1F),
    "9": (0x17, 0x05, 0x1F),
    ".": (0x00, 0x00, 0x10),
    ":": (0x00, 0x0A, 0x00),
    "-": (0x00, 0x04, 0x00),
    "!": (0x00, 0x17, 0x00),
    "?": (0x02, 0x15, 0x02),
    "&": (0x0A, 0x15, 0x0A),
}


class Canvas:
    def __init__(self, width: int, height: int) -> None:
        self.width = width
        self.height = height
        self.pixels = bytearray(width * height * 4)

    def fill(self, x: int, y: int, width: int, height: int, color) -> None:
        left = max(x, 0)
        top = max(y, 0)
        right = min(x + width, self.width)
        bottom = min(y + height, self.height)
        if left >= right or top >= bottom:
            return
        rgba = bytes((*color, 255))
        for row in range(top, bottom):
            start = (row * self.width + left) * 4
            end = (row * self.width + right) * 4
            self.pixels[start:end] = rgba * (right - left)

    def put(self, x: int, y: int, color) -> None:
        if 0 <= x < self.width and 0 <= y < self.height:
            offset = (y * self.width + x) * 4
            self.pixels[offset : offset + 4] = bytes((*color, 255))

    def stroke(self, x: int, y: int, width: int, height: int, color) -> None:
        if width <= 0 or height <= 0:
            return
        self.fill(x, y, width, 1, color)
        self.fill(x, y + height - 1, width, 1, color)
        self.fill(x, y, 1, height, color)
        self.fill(x + width - 1, y, 1, height, color)

    def text(self, x: int, y: int, text: str, color, selected=None) -> None:
        if selected is None:
            selected = set()
        for index, character in enumerate(text):
            cell = x + index * CELL_WIDTH
            if index in selected:
                self.fill(cell, y, CELL_WIDTH, GLYPH_HEIGHT, HIGHLIGHT)
                ink = HIGHLIGHT_TEXT
            else:
                ink = color
            columns = FONT.get(character.upper())
            if columns is None:
                continue
            for column, bits in enumerate(columns):
                for row in range(GLYPH_HEIGHT):
                    if bits & (1 << row):
                        self.put(cell + column, y + row, ink)


def text_width(text: str) -> int:
    return 0 if not text else len(text) * CELL_WIDTH - 1


def thumb_rect(minimum: int, maximum: int, page: int, position: int, track):
    """The documented thumb rule: page/span of the track, then travel."""
    if minimum >= maximum:
        return None
    x, y, width, height = track
    if height < 8:
        return None
    span = maximum - minimum + 1
    page = max(min(page, span), 1)
    thumb = max(min(height * page // span, height), 8)
    travel = height - thumb
    maximum_position = max(maximum - page + 1, minimum) if page else maximum
    if span <= page or maximum_position <= minimum:
        offset = 0
    else:
        offset = travel * (position - minimum) // (maximum_position - minimum)
    return (x, y + offset, width, thumb)


def build_surface():
    canvas = Canvas(WIDTH, HEIGHT)
    canvas.fill(0, 0, WIDTH, HEIGHT, WHITE)

    # Static: text one pixel inside its rectangle, no background of its own.
    canvas.text(8 + 1, 8 + 1, "HELLO", BLACK)

    # Button: face, shadow border, sunken top/left when checked, centred text.
    bx, by, bw, bh = 8, 24, 48, 20
    canvas.fill(bx, by, bw, bh, FACE)
    canvas.stroke(bx, by, bw, bh, SHADOW)
    canvas.fill(bx + 1, by + 1, bw - 2, 1, DARK)
    canvas.fill(bx + 1, by + 1, 1, bh - 2, DARK)
    text_x = bx + max(bw - text_width("OK"), 0) // 2
    text_y = by + max(bh - GLYPH_HEIGHT, 0) // 2
    canvas.text(text_x, text_y, "OK", BLACK)

    # Edit: white client, border, text at (3, 3), selection cells highlighted.
    ex, ey, ew, eh = 8, 52, 120, 20
    canvas.fill(ex, ey, ew, eh, WHITE)
    canvas.stroke(ex, ey, ew, eh, SHADOW)
    canvas.text(ex + 3, ey + 3, "Item", BLACK, selected={0, 1})

    # Scrollbar: track, two arrow boxes, and the thumb from the range.
    sx, sy, sw, sh = 136, 8, 16, 80
    canvas.fill(sx, sy, sw, sh, TRACK)
    canvas.stroke(sx, sy, sw, sh, SHADOW)
    inner = (sx + 1, sy + 1, sw - 2, sh - 2)
    ix, iy, iw, ih = inner
    for box_top in (iy, iy + ih - 16):
        canvas.fill(ix, box_top, iw, 16, FACE)
        canvas.fill(ix + iw // 2 - 1, box_top + 16 // 2 - 1, 3, 3, DARK)
    # The thumb travels between the two sixteen-pixel arrow boxes.
    travel = (inner[0], inner[1] + 16, inner[2], inner[3] - 32)
    thumb = thumb_rect(0, 100, 10, 50, travel)
    if thumb:
        tx, ty, tw, th = thumb
        canvas.fill(tx, ty, tw, th, FACE)
        canvas.stroke(tx, ty, tw, th, DARK)

    geometry = {
        "surface": {"width": WIDTH, "height": HEIGHT},
        "window": {"background": list(WHITE) + [255]},
        "static": {
            "rect": [8, 8, 60, 9],
            "text": "HELLO",
            "text_origin": [9, 9],
            "key_pixels": [
                {"point": [9, 9], "color": list(BLACK) + [255]},
                {"point": [12, 9], "color": list(WHITE) + [255]},
            ],
        },
        "button": {
            "rect": [bx, by, bw, bh],
            "text": "OK",
            "checked": True,
            "text_origin": [text_x, text_y],
            "key_pixels": [
                {"point": [bx, by], "color": list(SHADOW) + [255]},
                {"point": [bx + 1, by + 1], "color": list(DARK) + [255]},
                {"point": [bx + 12, by + 6], "color": list(FACE) + [255]},
                {"point": [text_x, text_y + 1], "color": list(BLACK) + [255]},
            ],
        },
        "edit": {
            "rect": [ex, ey, ew, eh],
            "text": "Item",
            "selection": [0, 2],
            "text_origin": [ex + 3, ey + 3],
            "key_pixels": [
                {"point": [ex, ey], "color": list(SHADOW) + [255]},
                {"point": [ex + 3, ey + 3], "color": list(HIGHLIGHT_TEXT) + [255]},
                {"point": [ex + 3, ey + 4], "color": list(HIGHLIGHT) + [255]},
                {"point": [ex + 3 + 2 * CELL_WIDTH, ey + 3], "color": list(BLACK) + [255]},
            ],
        },
        "scrollbar": {
            "rect": [sx, sy, sw, sh],
            "range": [0, 100],
            "page": 10,
            "position": 50,
            "inner": list(inner),
            "travel": list(travel),
            "thumb": list(thumb) if thumb else None,
            "key_pixels": [
                {"point": [sx, sy], "color": list(SHADOW) + [255]},
                {"point": [ix + iw // 2, iy + 16 // 2], "color": list(DARK) + [255]},
                {"point": [ix + 4, iy + 20], "color": list(TRACK) + [255]},
                {"point": [thumb[0], thumb[1]], "color": list(DARK) + [255]} if thumb else {"point": [ix, iy], "color": list(TRACK) + [255]},
                {"point": [thumb[0] + 4, thumb[1] + 4], "color": list(FACE) + [255]} if thumb else {"point": [ix, iy], "color": list(TRACK) + [255]},
            ],
        },
    }
    return bytes(canvas.pixels), geometry


def font_chart() -> bytes:
    """One line per documented glyph: code point and three column bytes."""
    lines = [
        f"{ord(character):04x} {columns[0]:02x} {columns[1]:02x} {columns[2]:02x}"
        for character, columns in sorted(FONT.items())
    ]
    return ("\n".join(lines) + "\n").encode()


def expected_files():
    pixels, geometry = build_surface()
    return {
        SURFACE_NAME: pixels,
        GEOMETRY_NAME: (json.dumps(geometry, indent=2, sort_keys=True) + "\n").encode(),
        FONT_NAME: font_chart(),
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--write", action="store_true", help="write the fixtures")
    group.add_argument("--check", action="store_true", help="compare with the fixtures")
    arguments = parser.parse_args()

    files = expected_files()
    if arguments.write:
        FIXTURES.mkdir(parents=True, exist_ok=True)
        for name, data in files.items():
            (FIXTURES / name).write_bytes(data)
        print(json.dumps(build_surface()[1], indent=2, sort_keys=True))
        return 0

    errors = []
    for name, data in files.items():
        path = FIXTURES / name
        if not path.is_file():
            errors.append(f"{path}: missing")
        elif path.read_bytes() != data:
            errors.append(f"{path}: differs from the documented scene")
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    print(f"Checked {len(files)} paint fixtures.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
