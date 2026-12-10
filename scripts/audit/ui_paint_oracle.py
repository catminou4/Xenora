#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent oracle for the headless desktop paint path.

This script does not import the Rust crate and does not read its source. It
builds the paint scenes from Xenora's fixed headless geometry, the public
Microsoft Learn colour relationships, the font metrics and character set in
``docs/runtime/desktop-ui.md``, and its own 3x5 glyph table (the docs do not
list per-pixel glyph data), then writes the expected RGBA surface, geometry
and glyph chart as fixtures. The geometry is a project policy, not a Windows
measurement; this is a second implementation, not an external renderer.

The first scene is one 160x96 window with a white client area and four
children:

* a static at (8, 8, 60, 9) with the text ``HELLO``;
* a checked button at (8, 24, 48, 20) with the text ``OK``;
* an edit at (8, 52, 120, 20) with the text ``Item`` and bytes 0..2 selected;
* a vertical scrollbar at (136, 8, 16, 80) with range 0..100, page 10 and
  position 50.

The second scene is one 120x64 window with a white client area and two
children:

* a list box at (4, 4, 60, 52) with the items ``ONE``, ``TWO`` and ``THREE``
  and index 1 selected;
* a combo box at (72, 4, 44, 16) with the selected text ``TWO``.

The third scene is one 120x64 window with a list box at (4, 4, 92, 52),
``WS_VSCROLL``, ten items ``ITEM0`` to ``ITEM9``, top index 3 and item 5
selected. Six rows fit, so the bar shows a thumb for page 6 of range 0..9.

The fourth scene is one 120x64 window with a multiple-selection list box at
(4, 4, 80, 52), five items and items 1 and 3 selected. It has no scrollbar.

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
CONTROLS_SURFACE_NAME = "controls-scene.rgba"
CONTROLS_GEOMETRY_NAME = "controls-scene.json"
LIST_SCROLL_SURFACE_NAME = "list-scroll-scene.rgba"
LIST_SCROLL_GEOMETRY_NAME = "list-scroll-scene.json"
LIST_MULTI_SURFACE_NAME = "list-multi-scene.rgba"
LIST_MULTI_GEOMETRY_NAME = "list-multi-scene.json"
EDIT_CARET_SURFACE_NAME = "edit-caret-scene.rgba"
EDIT_CARET_GEOMETRY_NAME = "edit-caret-scene.json"
EDIT_SELECTION_SURFACE_NAME = "edit-selection-scene.rgba"
EDIT_SELECTION_GEOMETRY_NAME = "edit-selection-scene.json"
EDIT_SCROLL_SURFACE_NAME = "edit-scroll-scene.rgba"
EDIT_SCROLL_GEOMETRY_NAME = "edit-scroll-scene.json"
EDIT_PASSWORD_SURFACE_NAME = "edit-password-scene.rgba"
EDIT_PASSWORD_GEOMETRY_NAME = "edit-password-scene.json"
EDIT_MULTILINE_SURFACE_NAME = "edit-multiline-scene.rgba"
EDIT_MULTILINE_GEOMETRY_NAME = "edit-multiline-scene.json"
EDIT_BLUR_SURFACE_NAME = "edit-blur-scene.rgba"
EDIT_BLUR_GEOMETRY_NAME = "edit-blur-scene.json"
EDIT_NOHIDESEL_SURFACE_NAME = "edit-nohidesel-scene.rgba"
EDIT_NOHIDESEL_GEOMETRY_NAME = "edit-nohidesel-scene.json"
FONT_NAME = "font-chart.txt"

WIDTH = 160
HEIGHT = 96
CONTROLS_WIDTH = 120
CONTROLS_HEIGHT = 64

WHITE = (255, 255, 255)
BLACK = (0, 0, 0)
FACE = (240, 240, 240)
SHADOW = (160, 160, 160)
DARK = (105, 105, 105)
GRAY = (109, 109, 109)
TRACK = (227, 227, 227)
HIGHLIGHT = (0, 120, 215)
HIGHLIGHT_TEXT = (255, 255, 255)

CELL_WIDTH = 4
GLYPH_HEIGHT = 5
LIST_ITEM_HEIGHT = 8
COMBO_ARROW_WIDTH = 16
WS_VSCROLL = 0x0020_0000
LBS_NOINTEGRALHEIGHT = 0x0100
LBS_DISABLENOSCROLL = 0x1000
LBS_MULTIPLESEL = 0x0008

ES_MULTILINE = 0x0004
ES_PASSWORD = 0x0020
ES_AUTOVSCROLL = 0x0040
ES_AUTOHSCROLL = 0x0080
ES_NOHIDESEL = 0x0100
EDIT_LINE_HEIGHT = 8
EDIT_CELL_WIDTH = 4
PASSWORD_MASK = (0x02, 0x07, 0x02)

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


def draw_scrollbar_widget(
    canvas, x, y, width, height, minimum, maximum, page, position, enabled=True
):
    """The existing scrollbar chrome: track, two arrow boxes and a thumb."""
    canvas.fill(x, y, width, height, TRACK)
    canvas.stroke(x, y, width, height, SHADOW)
    if width - 2 < 3 or height - 2 < 32:
        return None
    ix, iy, iw, ih = x + 1, y + 1, width - 2, height - 2
    for box_top in (iy, iy + ih - 16):
        canvas.fill(ix, box_top, iw, 16, FACE)
        canvas.fill(ix + iw // 2 - 1, box_top + 16 // 2 - 1, 3, 3, DARK)
    travel = (ix, iy + 16, iw, ih - 32)
    thumb = thumb_rect(minimum, maximum, page, position, travel) if enabled else None
    if thumb:
        tx, ty, tw, th = thumb
        canvas.fill(tx, ty, tw, th, FACE)
        canvas.stroke(tx, ty, tw, th, DARK)
    return travel, thumb


def draw_list_box(
    canvas, x, y, width, height, items, selected, enabled=True, top=0, style=0
):
    """White client, shadow border and one eight-pixel row per visible item.

    Rows start at the top index. A selected row gets a highlight band that
    stops before the bottom border and never covers the side borders or the
    scrollbar. Text is clipped to the text area and is skipped on a partial
    last row. A disabled box uses gray text and no band.

    ``LBS_NOINTEGRALHEIGHT`` counts a partly visible last row. ``WS_VSCROLL``
    shows a vertical scrub bar when the items overflow, or disabled with
    ``LBS_DISABLENOSCROLL`` when they fit.
    """
    canvas.fill(x, y, width, height, WHITE)
    canvas.stroke(x, y, width, height, SHADOW)
    if width <= 2 or height <= 2:
        return {"visible": 0, "top": 0, "bar": None}
    inner_width = width - 2
    inner_height = height - 2
    if inner_height <= 0:
        visible = 0
    elif style & LBS_NOINTEGRALHEIGHT:
        visible = (inner_height + LIST_ITEM_HEIGHT - 1) // LIST_ITEM_HEIGHT
    else:
        visible = inner_height // LIST_ITEM_HEIGHT
    overflow = len(items) > visible
    show_bar = bool(style & WS_VSCROLL) and (
        overflow or bool(style & LBS_DISABLENOSCROLL)
    )
    bar_width = min(16, inner_width) if show_bar else 0
    text_width = inner_width - bar_width
    left = x + 2
    columns = max(text_width - 1, 0) // CELL_WIDTH
    bottom = y + height - 1
    top = max(0, min(top, max(0, len(items) - max(visible, 1))))
    if isinstance(selected, int):
        chosen = {selected} if selected >= 0 else set()
    else:
        chosen = set(selected)
    for row in range(visible):
        index = top + row
        if index >= len(items):
            break
        row_top = y + 1 + row * LIST_ITEM_HEIGHT
        band = max(0, min(LIST_ITEM_HEIGHT - 1, bottom - row_top))
        if band <= 0:
            break
        chosen_row = enabled and index in chosen
        if chosen_row:
            canvas.fill(x + 1, row_top, text_width, band, HIGHLIGHT)
        text_top = row_top + 1
        if text_top + GLYPH_HEIGHT > bottom:
            continue
        if not enabled:
            ink = GRAY
        elif chosen_row:
            ink = HIGHLIGHT_TEXT
        else:
            ink = BLACK
        canvas.text(left, text_top, items[index][:columns], ink)
    bar = None
    if show_bar:
        bar_x = x + width - 1 - bar_width
        bar = draw_scrollbar_widget(
            canvas,
            bar_x,
            y + 1,
            bar_width,
            inner_height,
            0,
            max(len(items) - 1, 0),
            max(visible, 1),
            top,
            enabled and overflow,
        )
    return {"visible": visible, "top": top, "bar": bar}


def draw_edit_control(
    canvas,
    x,
    y,
    width,
    height,
    text,
    style=0,
    selection=None,
    caret=None,
    focused=False,
    top_line=0,
    left_cell=0,
    password_char=None,
    enabled=True,
):
    """White client, shadow border, eight-pixel lines and four-pixel cells.

    An enabled, focused control draws selection bands with the documented cell
    geometry; ES_NOHIDESEL keeps the band after focus loss, and without it a
    blur hides the selection. Password text masks one unit per cell (an
    ES_PASSWORD control starts with an asterisk). A focused control draws a
    one-pixel caret at the caret cell, even with a selection. The renderer
    clips text to the inner width. There is no wrapping.
    """
    canvas.fill(x, y, width, height, WHITE)
    canvas.stroke(x, y, width, height, SHADOW)
    if width <= 2 or height <= 2:
        return
    left = x + 3
    top = y + 3
    inner_right = x + width - 2
    inner_bottom = y + height - 1
    content_width = max(width - 6, 0)
    columns = content_width // EDIT_CELL_WIDTH
    lines = text.split("\n")
    line_starts = []
    offset = 0
    for line in lines:
        line_starts.append(offset)
        offset += len(line) + 1
    selection_start, selection_end = selection if selection else (0, 0)
    has_selection = selection_start != selection_end
    show_selection = enabled and (focused or bool(style & ES_NOHIDESEL))
    show_caret = enabled and focused
    mask = None
    if not style & ES_MULTILINE:
        mask = (
            password_char
            if password_char is not None
            else ("*" if style & ES_PASSWORD else None)
        )
    top_line = min(max(top_line, 0), max(len(lines) - 1, 0))
    for line_index in range(top_line, len(lines)):
        line = lines[line_index]
        line_top = top + (line_index - top_line) * EDIT_LINE_HEIGHT
        if line_top + GLYPH_HEIGHT > inner_bottom:
            break
        line_start = line_starts[line_index]
        skipped = min(max(left_cell, 0), len(line))
        visible = min(len(line) - skipped, columns)
        text_width = max(visible * EDIT_CELL_WIDTH - 1, 0) if visible else 0
        alignment = style & 0x0003
        if alignment == 1:
            base = left + max(content_width - text_width, 0) // 2
        elif alignment == 2:
            base = left + max(content_width - text_width, 0)
        else:
            base = left
        for column, character in enumerate(line[skipped:]):
            if column >= columns:
                break
            cell_x = base + column * EDIT_CELL_WIDTH
            if cell_x + EDIT_CELL_WIDTH > inner_right:
                break
            index = line_start + skipped + column
            selected = selection_start <= index < selection_end
            visible_selection = selected and show_selection
            if visible_selection:
                canvas.fill(cell_x, line_top, EDIT_CELL_WIDTH, GLYPH_HEIGHT, HIGHLIGHT)
            if not enabled:
                ink = GRAY
            elif visible_selection:
                ink = HIGHLIGHT_TEXT
            else:
                ink = BLACK
            if mask is not None:
                for mask_column, bits in enumerate(FONT.get(mask.upper(), PASSWORD_MASK)):
                    for row in range(GLYPH_HEIGHT):
                        if bits & (1 << row):
                            canvas.put(cell_x + mask_column, line_top + row, ink)
            else:
                canvas.text(cell_x, line_top, [character], ink)
        if show_caret and caret is not None and line_start <= caret <= line_start + len(line):
            column = caret - line_start - skipped
            if 0 <= column <= columns:
                caret_x = base + column * EDIT_CELL_WIDTH
                if caret_x < inner_right:
                    canvas.fill(caret_x, line_top, 1, GLYPH_HEIGHT, BLACK)


def draw_combo_box(canvas, x, y, width, height, text, enabled=True):
    """Face client, shadow border, a sixteen-pixel arrow field at the right,
    vertically centred selected text at x + 3, and a 3x3 mark in the arrow.

    The text is clipped before the arrow field. The drop-down list and the
    editable field are not modelled.
    """
    canvas.fill(x, y, width, height, FACE)
    canvas.stroke(x, y, width, height, SHADOW)
    if width <= 2 or height <= 2:
        return
    arrow_width = min(COMBO_ARROW_WIDTH, width - 2)
    arrow_x = x + width - 1 - arrow_width
    arrow_y = y + 1
    arrow_height = height - 2
    canvas.fill(arrow_x, arrow_y, 1, arrow_height, SHADOW)
    mark_width = min(3, arrow_width)
    mark_height = min(3, arrow_height)
    mark_x = arrow_x + arrow_width // 2 - mark_width // 2
    mark_y = arrow_y + arrow_height // 2 - mark_height // 2
    canvas.fill(mark_x, mark_y, mark_width, mark_height, DARK)
    left = x + 3
    columns = max(arrow_x - left, 0) // CELL_WIDTH
    if arrow_height < GLYPH_HEIGHT:
        return
    text_y = arrow_y + (arrow_height - GLYPH_HEIGHT) // 2
    canvas.text(left, text_y, text[:columns], BLACK if enabled else GRAY)


def build_controls_scene():
    canvas = Canvas(CONTROLS_WIDTH, CONTROLS_HEIGHT)
    canvas.fill(0, 0, CONTROLS_WIDTH, CONTROLS_HEIGHT, WHITE)

    lx, ly, lw, lh = 4, 4, 60, 52
    draw_list_box(canvas, lx, ly, lw, lh, ["ONE", "TWO", "THREE"], 1)

    cx, cy, cw, ch = 72, 4, 44, 16
    draw_combo_box(canvas, cx, cy, cw, ch, "TWO")

    arrow_x = cx + cw - 1 - COMBO_ARROW_WIDTH
    arrow_y = cy + 1
    mark_x = arrow_x + COMBO_ARROW_WIDTH // 2 - 1
    mark_y = arrow_y + (ch - 2) // 2 - 1
    geometry = {
        "surface": {"width": CONTROLS_WIDTH, "height": CONTROLS_HEIGHT},
        "window": {"background": list(WHITE) + [255]},
        "list_box": {
            "rect": [lx, ly, lw, lh],
            "items": ["ONE", "TWO", "THREE"],
            "selected": 1,
            "item_height": LIST_ITEM_HEIGHT,
            "text_origin": [lx + 2, ly + 2],
            "selection_band": [lx + 1, ly + 2 + LIST_ITEM_HEIGHT - 1, lw - 2, LIST_ITEM_HEIGHT - 1],
            "key_pixels": [
                {"point": [lx, ly], "color": list(SHADOW) + [255]},
                {"point": [lx + 2, ly + 3], "color": list(BLACK) + [255]},
                {"point": [lx + 1, ly + 10], "color": list(HIGHLIGHT) + [255]},
                {"point": [lx + 2, ly + 10], "color": list(HIGHLIGHT_TEXT) + [255]},
                {"point": [lx + 2, ly + 18], "color": list(BLACK) + [255]},
            ],
        },
        "combo_box": {
            "rect": [cx, cy, cw, ch],
            "text": "TWO",
            "text_origin": [cx + 3, cy + max(ch - GLYPH_HEIGHT, 0) // 2],
            "arrow": [arrow_x, arrow_y, COMBO_ARROW_WIDTH, ch - 2],
            "key_pixels": [
                {"point": [cx, cy], "color": list(SHADOW) + [255]},
                {"point": [cx + 3, cy + 5], "color": list(BLACK) + [255]},
                {"point": [arrow_x, arrow_y], "color": list(SHADOW) + [255]},
                {"point": [mark_x, mark_y], "color": list(DARK) + [255]},
            ],
        },
    }
    return bytes(canvas.pixels), geometry


def build_list_scroll_scene():
    width, height = 120, 64
    canvas = Canvas(width, height)
    canvas.fill(0, 0, width, height, WHITE)
    lx, ly, lw, lh = 4, 4, 92, 52
    items = [f"ITEM{index}" for index in range(10)]
    selected = 5
    top = 3
    draw_list_box(
        canvas, lx, ly, lw, lh, items, {selected}, top=top, style=WS_VSCROLL
    )
    bar_x = lx + lw - 1 - 16
    travel = (bar_x + 1, ly + 1 + 16, 14, lh - 2 - 32)
    thumb = thumb_rect(0, 9, 6, top, travel)
    geometry = {
        "surface": {"width": width, "height": height},
        "window": {"background": list(WHITE) + [255]},
        "list_box": {
            "rect": [lx, ly, lw, lh],
            "items": items,
            "selection_mode": "single",
            "selected": [selected],
            "top": top,
            "visible": 6,
            "text_area": [lx + 1, ly + 1, lw - 2 - 16, lh - 2],
            "scrollbar": {
                "rect": [bar_x, ly + 1, 16, lh - 2],
                "range": [0, 9],
                "page": 6,
                "position": top,
                "thumb": list(thumb) if thumb else None,
            },
            "key_pixels": [
                {"point": [lx, ly], "color": list(SHADOW) + [255]},
                {"point": [lx + 2, ly + 2], "color": list(BLACK) + [255]},
                {"point": [lx + 1, ly + 17], "color": list(HIGHLIGHT) + [255]},
                {"point": [lx + 2, ly + 18], "color": list(HIGHLIGHT_TEXT) + [255]},
                {"point": [lx + 2 + 5 * CELL_WIDTH, ly + 18], "color": list(HIGHLIGHT) + [255]},
                {"point": [bar_x, ly + 1], "color": list(SHADOW) + [255]},
                {"point": [bar_x + 5, ly + 18], "color": list(TRACK) + [255]},
                {"point": [thumb[0], thumb[1]], "color": list(DARK) + [255]} if thumb else {"point": [bar_x + 1, ly + 20], "color": list(TRACK) + [255]},
            ],
        },
    }
    return bytes(canvas.pixels), geometry


def build_list_multi_scene():
    width, height = 120, 64
    canvas = Canvas(width, height)
    canvas.fill(0, 0, width, height, WHITE)
    lx, ly, lw, lh = 4, 4, 80, 52
    items = ["ALPHA", "BRAVO", "CHARLIE", "DELTA", "ECHO"]
    selected = {1, 3}
    draw_list_box(canvas, lx, ly, lw, lh, items, selected, style=LBS_MULTIPLESEL)
    geometry = {
        "surface": {"width": width, "height": height},
        "window": {"background": list(WHITE) + [255]},
        "list_box": {
            "rect": [lx, ly, lw, lh],
            "items": items,
            "selection_mode": "multiple",
            "selected": sorted(selected),
            "top": 0,
            "visible": 6,
            "scrollbar": None,
            "key_pixels": [
                {"point": [lx, ly], "color": list(SHADOW) + [255]},
                {"point": [lx + 2, ly + 4], "color": list(BLACK) + [255]},
                {"point": [lx + 1, ly + 9], "color": list(HIGHLIGHT) + [255]},
                {"point": [lx + 2, ly + 10], "color": list(HIGHLIGHT_TEXT) + [255]},
                {"point": [lx + 1, ly + 25], "color": list(HIGHLIGHT) + [255]},
                {"point": [lx + 2, ly + 26], "color": list(HIGHLIGHT_TEXT) + [255]},
                {"point": [lx + lw - 1, ly + 10], "color": list(SHADOW) + [255]},
                {"point": [lx + 1, ly + lh - 1], "color": list(SHADOW) + [255]},
            ],
        },
    }
    return bytes(canvas.pixels), geometry


def build_edit_caret_scene():
    width, height = 100, 32
    canvas = Canvas(width, height)
    canvas.fill(0, 0, width, height, WHITE)
    x, y, w, h = 4, 4, 80, 20
    draw_edit_control(canvas, x, y, w, h, "AB", caret=2, focused=True)
    geometry = {
        "surface": {"width": width, "height": height},
        "window": {"background": list(WHITE) + [255]},
        "edit": {
            "rect": [x, y, w, h],
            "text": "AB",
            "style": "ES_LEFT",
            "selection": None,
            "caret": 2,
            "focused": True,
            "top_line": 0,
            "left_cell": 0,
            "text_origin": [x + 3, y + 3],
            "caret_rect": [x + 3 + 2 * EDIT_CELL_WIDTH, y + 3, 1, GLYPH_HEIGHT],
            "key_pixels": [
                {"point": [x, y], "color": list(SHADOW) + [255]},
                {"point": [x + 3, y + 3], "color": list(WHITE) + [255]},
                {"point": [x + 4, y + 3], "color": list(BLACK) + [255]},
                {"point": [x + 7, y + 3], "color": list(BLACK) + [255]},
                {"point": [x + 11, y + 3], "color": list(BLACK) + [255]},
                {"point": [x + 14, y + 3], "color": list(WHITE) + [255]},
            ],
        },
    }
    return bytes(canvas.pixels), geometry


def build_edit_selection_scene():
    width, height = 120, 32
    canvas = Canvas(width, height)
    canvas.fill(0, 0, width, height, WHITE)
    x, y, w, h = 4, 4, 100, 20
    draw_edit_control(
        canvas, x, y, w, h, "HELLO", selection=(1, 4), caret=4, focused=True
    )
    geometry = {
        "surface": {"width": width, "height": height},
        "window": {"background": list(WHITE) + [255]},
        "edit": {
            "rect": [x, y, w, h],
            "text": "HELLO",
            "style": "ES_LEFT",
            "selection": [1, 4],
            "caret": 4,
            "focused": True,
            "top_line": 0,
            "left_cell": 0,
            "text_origin": [x + 3, y + 3],
            "caret_rect": [x + 3 + 4 * EDIT_CELL_WIDTH, y + 3, 1, GLYPH_HEIGHT],
            "key_pixels": [
                {"point": [x, y], "color": list(SHADOW) + [255]},
                {"point": [x + 3, y + 3], "color": list(BLACK) + [255]},
                {"point": [x + 10, y + 3], "color": list(HIGHLIGHT) + [255]},
                {"point": [x + 7, y + 4], "color": list(HIGHLIGHT_TEXT) + [255]},
                {"point": [x + 19, y + 3], "color": list(BLACK) + [255]},
                {"point": [x + 20, y + 3], "color": list(BLACK) + [255]},
            ],
        },
    }
    return bytes(canvas.pixels), geometry


def build_edit_scroll_scene():
    width, height = 120, 64
    canvas = Canvas(width, height)
    canvas.fill(0, 0, width, height, WHITE)
    x, y, w, h = 4, 4, 80, 48
    text = "ALPHA\nBRAVO\nCHARLIE\nDELTA"
    draw_edit_control(
        canvas,
        x,
        y,
        w,
        h,
        text,
        style=ES_MULTILINE | ES_AUTOVSCROLL | ES_AUTOHSCROLL,
        top_line=2,
        left_cell=1,
    )
    geometry = {
        "surface": {"width": width, "height": height},
        "window": {"background": list(WHITE) + [255]},
        "edit": {
            "rect": [x, y, w, h],
            "text": text.split("\n"),
            "style": "ES_MULTILINE|ES_AUTOVSCROLL|ES_AUTOHSCROLL",
            "selection": None,
            "caret": None,
            "focused": False,
            "top_line": 2,
            "left_cell": 1,
            "text_origin": [x + 3, y + 3],
            "key_pixels": [
                {"point": [x, y], "color": list(SHADOW) + [255]},
                {"point": [x + 3, y + 3], "color": list(BLACK) + [255]},
                {"point": [x + 3, y + 3 + EDIT_LINE_HEIGHT], "color": list(BLACK) + [255]},
                {"point": [x + 3, y + 3 + 2 * EDIT_LINE_HEIGHT], "color": list(WHITE) + [255]},
            ],
        },
    }
    return bytes(canvas.pixels), geometry


def build_edit_password_scene():
    width, height = 100, 32
    canvas = Canvas(width, height)
    canvas.fill(0, 0, width, height, WHITE)
    x, y, w, h = 4, 4, 80, 20
    draw_edit_control(
        canvas, x, y, w, h, "SECRET", style=ES_PASSWORD, caret=6, focused=True
    )
    geometry = {
        "surface": {"width": width, "height": height},
        "window": {"background": list(WHITE) + [255]},
        "edit": {
            "rect": [x, y, w, h],
            "text": "SECRET",
            "style": "ES_PASSWORD",
            "selection": None,
            "caret": 6,
            "focused": True,
            "top_line": 0,
            "left_cell": 0,
            "text_origin": [x + 3, y + 3],
            "caret_rect": [x + 3 + 6 * EDIT_CELL_WIDTH, y + 3, 1, GLYPH_HEIGHT],
            "key_pixels": [
                {"point": [x, y], "color": list(SHADOW) + [255]},
                {"point": [x + 4, y + 4], "color": list(BLACK) + [255]},
                {"point": [x + 7, y + 4], "color": list(BLACK) + [255]},
                {"point": [x + 27, y + 3], "color": list(BLACK) + [255]},
                {"point": [x + 28, y + 3], "color": list(WHITE) + [255]},
            ],
        },
    }
    return bytes(canvas.pixels), geometry


def build_edit_multiline_scene():
    width, height = 120, 64
    canvas = Canvas(width, height)
    canvas.fill(0, 0, width, height, WHITE)
    x, y, w, h = 4, 4, 100, 48
    text = "ONE\nTWO\nTHREE"
    draw_edit_control(
        canvas,
        x,
        y,
        w,
        h,
        text,
        style=ES_MULTILINE | ES_AUTOVSCROLL,
        selection=(4, 8),
        caret=8,
        focused=True,
    )
    geometry = {
        "surface": {"width": width, "height": height},
        "window": {"background": list(WHITE) + [255]},
        "edit": {
            "rect": [x, y, w, h],
            "text": text.split("\n"),
            "style": "ES_MULTILINE|ES_AUTOVSCROLL",
            "selection": [4, 8],
            "caret": 8,
            "focused": True,
            "top_line": 0,
            "left_cell": 0,
            "text_origin": [x + 3, y + 3],
            "caret_rect": [x + 3, y + 3 + 2 * EDIT_LINE_HEIGHT, 1, GLYPH_HEIGHT],
            "key_pixels": [
                {"point": [x, y], "color": list(SHADOW) + [255]},
                {"point": [x + 4, y + 3], "color": list(BLACK) + [255]},
                {"point": [x + 3, y + 3 + EDIT_LINE_HEIGHT], "color": list(HIGHLIGHT_TEXT) + [255]},
                {"point": [x + 6, y + 3 + EDIT_LINE_HEIGHT], "color": list(HIGHLIGHT) + [255]},
                {"point": [x + 3, y + 3 + 2 * EDIT_LINE_HEIGHT], "color": list(BLACK) + [255]},
                {"point": [x + 3, y + 3 + 2 * EDIT_LINE_HEIGHT + 1], "color": list(BLACK) + [255]},
            ],
        },
    }
    return bytes(canvas.pixels), geometry


def build_edit_blur_scene():
    """An unfocused edit hides its selection and its caret."""
    width, height = 120, 32
    canvas = Canvas(width, height)
    canvas.fill(0, 0, width, height, WHITE)
    x, y, w, h = 4, 4, 100, 20
    draw_edit_control(canvas, x, y, w, h, "HELLO", selection=(1, 4), caret=4)
    geometry = {
        "surface": {"width": width, "height": height},
        "window": {"background": list(WHITE) + [255]},
        "edit": {
            "rect": [x, y, w, h],
            "text": "HELLO",
            "style": "ES_LEFT",
            "selection": [1, 4],
            "caret": 4,
            "focused": False,
            "top_line": 0,
            "left_cell": 0,
            "text_origin": [x + 3, y + 3],
            "key_pixels": [
                {"point": [x, y], "color": list(SHADOW) + [255]},
                {"point": [x + 3, y + 3], "color": list(BLACK) + [255]},
                {"point": [x + 10, y + 3], "color": list(WHITE) + [255]},
                {"point": [x + 7, y + 4], "color": list(BLACK) + [255]},
                {"point": [x + 19, y + 3], "color": list(WHITE) + [255]},
            ],
        },
    }
    return bytes(canvas.pixels), geometry


def build_edit_nohidesel_scene():
    """ES_NOHIDESEL keeps the selection after focus loss, without a caret."""
    width, height = 120, 32
    canvas = Canvas(width, height)
    canvas.fill(0, 0, width, height, WHITE)
    x, y, w, h = 4, 4, 100, 20
    draw_edit_control(
        canvas,
        x,
        y,
        w,
        h,
        "HELLO",
        style=ES_NOHIDESEL,
        selection=(1, 4),
        caret=4,
    )
    geometry = {
        "surface": {"width": width, "height": height},
        "window": {"background": list(WHITE) + [255]},
        "edit": {
            "rect": [x, y, w, h],
            "text": "HELLO",
            "style": "ES_NOHIDESEL",
            "selection": [1, 4],
            "caret": 4,
            "focused": False,
            "top_line": 0,
            "left_cell": 0,
            "text_origin": [x + 3, y + 3],
            "key_pixels": [
                {"point": [x, y], "color": list(SHADOW) + [255]},
                {"point": [x + 3, y + 3], "color": list(BLACK) + [255]},
                {"point": [x + 10, y + 3], "color": list(HIGHLIGHT) + [255]},
                {"point": [x + 7, y + 4], "color": list(HIGHLIGHT_TEXT) + [255]},
                {"point": [x + 19, y + 3], "color": list(WHITE) + [255]},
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
    controls, controls_geometry = build_controls_scene()
    scroll, scroll_geometry = build_list_scroll_scene()
    multi, multi_geometry = build_list_multi_scene()
    edit_caret, edit_caret_geometry = build_edit_caret_scene()
    edit_selection, edit_selection_geometry = build_edit_selection_scene()
    edit_scroll, edit_scroll_geometry = build_edit_scroll_scene()
    edit_password, edit_password_geometry = build_edit_password_scene()
    edit_multiline, edit_multiline_geometry = build_edit_multiline_scene()
    edit_blur, edit_blur_geometry = build_edit_blur_scene()
    edit_nohidesel, edit_nohidesel_geometry = build_edit_nohidesel_scene()
    return {
        SURFACE_NAME: pixels,
        GEOMETRY_NAME: (json.dumps(geometry, indent=2, sort_keys=True) + "\n").encode(),
        CONTROLS_SURFACE_NAME: controls,
        CONTROLS_GEOMETRY_NAME: (
            json.dumps(controls_geometry, indent=2, sort_keys=True) + "\n"
        ).encode(),
        LIST_SCROLL_SURFACE_NAME: scroll,
        LIST_SCROLL_GEOMETRY_NAME: (
            json.dumps(scroll_geometry, indent=2, sort_keys=True) + "\n"
        ).encode(),
        LIST_MULTI_SURFACE_NAME: multi,
        LIST_MULTI_GEOMETRY_NAME: (
            json.dumps(multi_geometry, indent=2, sort_keys=True) + "\n"
        ).encode(),
        EDIT_CARET_SURFACE_NAME: edit_caret,
        EDIT_CARET_GEOMETRY_NAME: (
            json.dumps(edit_caret_geometry, indent=2, sort_keys=True) + "\n"
        ).encode(),
        EDIT_SELECTION_SURFACE_NAME: edit_selection,
        EDIT_SELECTION_GEOMETRY_NAME: (
            json.dumps(edit_selection_geometry, indent=2, sort_keys=True) + "\n"
        ).encode(),
        EDIT_SCROLL_SURFACE_NAME: edit_scroll,
        EDIT_SCROLL_GEOMETRY_NAME: (
            json.dumps(edit_scroll_geometry, indent=2, sort_keys=True) + "\n"
        ).encode(),
        EDIT_PASSWORD_SURFACE_NAME: edit_password,
        EDIT_PASSWORD_GEOMETRY_NAME: (
            json.dumps(edit_password_geometry, indent=2, sort_keys=True) + "\n"
        ).encode(),
        EDIT_MULTILINE_SURFACE_NAME: edit_multiline,
        EDIT_MULTILINE_GEOMETRY_NAME: (
            json.dumps(edit_multiline_geometry, indent=2, sort_keys=True) + "\n"
        ).encode(),
        EDIT_BLUR_SURFACE_NAME: edit_blur,
        EDIT_BLUR_GEOMETRY_NAME: (
            json.dumps(edit_blur_geometry, indent=2, sort_keys=True) + "\n"
        ).encode(),
        EDIT_NOHIDESEL_SURFACE_NAME: edit_nohidesel,
        EDIT_NOHIDESEL_GEOMETRY_NAME: (
            json.dumps(edit_nohidesel_geometry, indent=2, sort_keys=True) + "\n"
        ).encode(),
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
        print(json.dumps(build_controls_scene()[1], indent=2, sort_keys=True))
        print(json.dumps(build_list_scroll_scene()[1], indent=2, sort_keys=True))
        print(json.dumps(build_list_multi_scene()[1], indent=2, sort_keys=True))
        print(json.dumps(build_edit_caret_scene()[1], indent=2, sort_keys=True))
        print(json.dumps(build_edit_selection_scene()[1], indent=2, sort_keys=True))
        print(json.dumps(build_edit_scroll_scene()[1], indent=2, sort_keys=True))
        print(json.dumps(build_edit_password_scene()[1], indent=2, sort_keys=True))
        print(json.dumps(build_edit_multiline_scene()[1], indent=2, sort_keys=True))
        print(json.dumps(build_edit_blur_scene()[1], indent=2, sort_keys=True))
        print(json.dumps(build_edit_nohidesel_scene()[1], indent=2, sort_keys=True))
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
