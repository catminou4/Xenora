#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Clean-room generator of the original synthetic test font xenora-synth.ttf.

Every glyph is original vector artwork authored in this file: uppercase
letters, digits and punctuation are 5x7 grid patterns drawn as outlines of
unit squares; lowercase letters are the same shapes scaled to 80 percent
height (small-caps style, a documented simplification of this test font);
'O'/'o' additionally exercise quadratic off-curve TrueType control points;
U+00E9 (e-acute) is a composite glyph referencing 'e' plus the acute
component with an XY translation. The font carries cmap format 4, kern
format 0 (pair 'A','V'), GSUB fi/fl/ffi ligatures, GPOS class-pair To,
original Hebrew glyphs and loca long. Deterministic zeroed head dates ensure
the output is byte-identical across runs. `--check` verifies the committed
fixture against regeneration.
"""

import struct
import sys

# --- Original 5x7 glyph artwork (authored for this fixture) ---------------

PATTERNS = {
    'A': [".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#"],
    'B': ["####.", "#...#", "#...#", "####.", "#...#", "#...#", "####."],
    'C': [".####", "#....", "#....", "#....", "#....", "#....", ".####"],
    'D': ["###..", "#..#.", "#...#", "#...#", "#...#", "#..#.", "###.."],
    'E': ["#####", "#....", "#....", "####.", "#....", "#....", "#####"],
    'F': ["#####", "#....", "#....", "####.", "#....", "#....", "#...."],
    'G': [".####", "#....", "#....", "#.###", "#...#", "#...#", ".####"],
    'H': ["#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#"],
    'I': ["#####", "..#..", "..#..", "..#..", "..#..", "..#..", "#####"],
    'J': ["..###", "...#.", "...#.", "...#.", "...#.", "#..#.", ".##.."],
    'K': ["#...#", "#..#.", "#.#..", "##...", "#.#..", "#..#.", "#...#"],
    'L': ["#....", "#....", "#....", "#....", "#....", "#....", "#####"],
    'M': ["#...#", "##.##", "#.#.#", "#.#.#", "#...#", "#...#", "#...#"],
    'N': ["#...#", "##..#", "##..#", "#.#.#", "#..##", "#..##", "#...#"],
    'O': ["CIRCLE"],  # quadratic ellipse, see curve_glyph()
    'P': ["####.", "#...#", "#...#", "####.", "#....", "#....", "#...."],
    'Q': [".###.", "#...#", "#...#", "#...#", "#.#.#", "#..#.", ".##.#"],
    'R': ["####.", "#...#", "#...#", "####.", "#.#..", "#..#.", "#...#"],
    'S': [".####", "#....", "#....", ".###.", "....#", "....#", "####."],
    'T': ["#####", "..#..", "..#..", "..#..", "..#..", "..#..", "..#.."],
    'U': ["#...#", "#...#", "#...#", "#...#", "#...#", "#...#", ".###."],
    'V': ["#...#", "#...#", "#...#", "#...#", "#...#", ".#.#.", "..#.."],
    'W': ["#...#", "#...#", "#...#", "#.#.#", "#.#.#", "##.##", "#...#"],
    'X': ["#...#", "#...#", ".#.#.", "..#..", ".#.#.", "#...#", "#...#"],
    'Y': ["#...#", "#...#", ".#.#.", "..#..", "..#..", "..#..", "..#.."],
    'Z': ["#####", "....#", "...#.", "..#..", ".#...", "#....", "#####"],
    '0': [".###.", "#...#", "#..##", "#.#.#", "##..#", "#...#", ".###."],
    '1': ["..#..", ".##..", "..#..", "..#..", "..#..", "..#..", ".###."],
    '2': [".###.", "#...#", "....#", "..##.", ".#...", "#....", "#####"],
    '3': ["#####", "...#.", "..#..", "..##.", "....#", "#...#", ".###."],
    '4': ["...#.", "..##.", ".#.#.", "#..#.", "#####", "...#.", "...#."],
    '5': ["#####", "#....", "####.", "....#", "....#", "#...#", ".###."],
    '6': [".###.", "#....", "#....", "####.", "#...#", "#...#", ".###."],
    '7': ["#####", "....#", "...#.", "..#..", ".#...", ".#...", ".#..."],
    '8': [".###.", "#...#", "#...#", ".###.", "#...#", "#...#", ".###."],
    '9': [".###.", "#...#", "#...#", ".####", "....#", "....#", ".###."],
    '.': [".....", ".....", ".....", ".....", ".....", ".##..", ".##.."],
    ',': [".....", ".....", ".....", ".....", ".##..", ".##..", ".#..."],
    '!': ["..#..", "..#..", "..#..", "..#..", "..#..", ".....", "..#.."],
    '?': [".###.", "#...#", "....#", "..##.", "..#..", ".....", "..#.."],
    ':': [".....", ".##..", ".##..", ".....", ".##..", ".##..", "....."],
    ';': [".....", ".##..", ".##..", ".....", ".##..", ".##..", ".#..."],
    '-': [".....", ".....", ".....", ".###.", ".....", ".....", "....."],
    '_': [".....", ".....", ".....", ".....", ".....", ".....", "#####"],
    '+': [".....", "..#..", "..#..", "#####", "..#..", "..#..", "....."],
    '=': [".....", ".....", "#####", ".....", "#####", ".....", "....."],
    '(': ["...#.", "..#..", ".#...", ".#...", ".#...", "..#..", "...#."],
    ')': [".#...", "..#..", "...#.", "...#.", "...#.", "..#..", ".#..."],
    '/': ["....#", "....#", "...#.", "..#..", ".#...", "#....", "#...."],
    '\\': ["#....", "#....", ".#...", "..#..", "...#.", "....#", "....#"],
    '*': [".....", "#.#.#", ".###.", "#####", ".###.", "#.#.#", "....."],
    "'": ["..#..", "..#..", "..#..", ".....", ".....", ".....", "....."],
    '"': [".#.#.", ".#.#.", ".#.#.", ".....", ".....", ".....", "....."],
    '<': ["...#.", "..#..", ".#...", "#....", ".#...", "..#..", "...#."],
    '>': [".#...", "..#..", "...#.", "....#", "...#.", "..#..", ".#..."],
    '[': [".###.", ".#...", ".#...", ".#...", ".#...", ".#...", ".###."],
    ']': ["###..", "...#.", "...#.", "...#.", "...#.", "...#.", "###.."],
    '{': ["...##", "..#..", "..#..", ".#...", "..#..", "..#..", "...##"],
    '}': ["##...", "..#..", "..#..", "...#.", "..#..", "..#..", "##..."],
    '|': ["..#..", "..#..", "..#..", "..#..", "..#..", "..#..", "..#.."],
    '@': [".###.", "#...#", "#.###", "#.#.#", "#.##.", "#....", ".###."],
    '#': [".#.#.", ".#.#.", "#####", ".#.#.", "#####", ".#.#.", ".#.#."],
    '$': ["..#..", ".####", "#.#..", ".###.", "..#.#", "####.", "..#.."],
    '%': ["##..#", "##.#.", "...#.", "..#..", ".#...", ".#.##", "#..##"],
    '&': [".##..", "#..#.", "#..#.", ".##..", "#.#.#", "#..#.", ".##.#"],
    '^': ["..#..", ".#.#.", "#...#", ".....", ".....", ".....", "....."],
    '~': [".....", ".....", ".##.#", "#.##.", ".....", ".....", "....."],
    '`': [".#...", "..#..", ".....", ".....", ".....", ".....", "....."],
}

UNITS_PER_EM = 1000
ASCENT = 800
DESCENT = -200
LINE_GAP = 200
# Grid placement inside the em: x in [100, 600], caps height y in [0, 700].
GRID_X0 = 100
GRID_W = 500
CAP_H = 700
ADVANCE = 700
SPACE_ADVANCE = 400
LOWER_SCALE_NUM = 4  # lowercase height is 4/5 of caps (small-caps style)
LOWER_SCALE_DEN = 5


def grid_contours(rows, scale=1.0, xoff=0, yoff=0):
    """Convert a 5x7 bitmap pattern into rectangle contours (font units)."""
    cell_w = GRID_W / 5.0
    cell_h = CAP_H / 7.0 * scale
    contours = []
    for row_i, row in enumerate(rows):
        for col_i, bit in enumerate(row):
            if bit != '#':
                continue
            x0 = GRID_X0 + xoff + col_i * cell_w
            x1 = x0 + cell_w
            # Row 0 is the cap top; font space is y-up, baseline at 0.
            y1 = CAP_H - row_i * cell_h + yoff
            y0 = y1 - cell_h
            contours.append([
                (round(x0), round(y0)),
                (round(x1), round(y0)),
                (round(x1), round(y1)),
                (round(x0), round(y1)),
            ])
    return contours


def curve_glyph(scale=1.0, yoff=0):
    """'O' as a quadratic ellipse: 8 on-curve points with off-curve controls.

    Points are in glyph space; each tuple is (x, y, on_curve). The ellipse
    is built from four quadratic arcs joining at the axis extremes.
    """
    cx, cy = 350, round(350 * scale) + yoff
    rx, ry = 250, round(350 * scale)
    # Quadratic arcs need control points at the corners of the bounding box
    # times the standard circle approximation factor.
    k = 0.5522847498 * 2  # quadratic control distance factor for a quarter arc
    contours = []
    points = []
    # Start at the right extreme, counterclockwise, alternating on/off.
    on = [
        (cx + rx, cy), (cx, cy + ry), (cx - rx, cy), (cx, cy - ry),
    ]
    off = [
        (cx + rx, cy + ry * k), (cx - rx, cy + ry * k),
        (cx - rx, cy - ry * k), (cx + rx, cy - ry * k),
    ]
    # Ring: on0 off0 on1 off1 on2 off2 on3 off3 (starting on-curve).
    ring = []
    for i in range(4):
        ring.append((on[i][0], on[i][1], True))
        ring.append((off[i][0], round(off[i][1]), False))
    # Rotate so the ring starts on-curve at index 0: it already does.
    contours.append(ring)
    return contours


def build_glyph_table_order():
    """Glyph index assignment: 0=.notdef, then ASCII 32..126, then é, acute."""
    order = ['.notdef']
    order.extend(chr(c) for c in range(32, 127))
    order.append('e-acute')   # composite: e + acute accent
    order.append('acute')     # the accent component alone
    order.extend(['fi', 'fl', 'ffi', 'א', 'ב'])
    return order


def glyph_for(ch):
    """Return (contours, advance) for a simple glyph character key."""
    if ch == '.notdef':
        # Empty contour set with a visible box, standard .notdef practice.
        rows = ["#####", "#...#", "#...#", "#...#", "#...#", "#...#", "#####"]
        return grid_contours(rows), ADVANCE
    if ch in ('fi', 'fl', 'ffi'):
        contours = []
        for index, letter in enumerate(ch):
            contours.extend(grid_contours(PATTERNS[letter.upper()], scale=0.8, xoff=index * 600))
        return contours, len(ch) * 600
    if ch == 'א':
        return grid_contours(["#...#", ".#.#.", "..#..", ".#.#.", "#...#", "#...#", "#...#"]), ADVANCE
    if ch == 'ב':
        return grid_contours(["####.", "....#", "....#", "....#", "....#", "....#", "#####"]), ADVANCE
    if ch == ' ':
        return [], SPACE_ADVANCE
    if ch == 'O':
        return curve_glyph(), ADVANCE
    if ch == 'o':
        return curve_glyph(scale=LOWER_SCALE_NUM / LOWER_SCALE_DEN), ADVANCE
    if ch.islower() and ch.upper() in PATTERNS:
        rows = PATTERNS[ch.upper()]
        if rows == ["CIRCLE"]:
            return curve_glyph(scale=LOWER_SCALE_NUM / LOWER_SCALE_DEN), ADVANCE
        scale = LOWER_SCALE_NUM / LOWER_SCALE_DEN
        return grid_contours(rows, scale=scale), ADVANCE
    if ch in PATTERNS:
        rows = PATTERNS[ch]
        if rows == ["CIRCLE"]:
            return curve_glyph(), ADVANCE
        return grid_contours(rows), ADVANCE
    return [], SPACE_ADVANCE


def acute_contours():
    """Acute accent: a small slanted rectangle above the x-height."""
    return [[(300, 780), (400, 880), (340, 880), (260, 780)]]


class GlyphData:
    def __init__(self):
        self.simple = {}   # key -> (contours, advance)
        self.composite = {}  # key -> list of (glyph_key, dx, dy)


def encode_simple_glyph(contours):
    """Encode contours of (x, y[, on]) points into glyf table bytes.

    Contours are lists of either (x, y) tuples (all on-curve) or
    (x, y, on) triples. Returns bytes for the glyph including header.
    """
    n_contours = len(contours)
    if n_contours == 0:
        return b''
    # Normalize into per-contour point lists with on-curve flags.
    # TrueType encoding note: consecutive off-curve points are legal in the
    # point ring (they imply midpoints); we emit the ring as designed.
    all_pts = []
    end_pts = []
    xs, ys = [], []
    for contour in contours:
        count = 0
        for pt in contour:
            x, y = pt[0], pt[1]
            on = pt[2] if len(pt) > 2 else True
            all_pts.append((round(x), round(y), on))
            xs.append(round(x))
            ys.append(round(y))
            count += 1
        end_pts.append(len(all_pts) - 1)
    if not all_pts:
        return b''
    x_min, x_max = min(xs), max(xs)
    y_min, y_max = min(ys), max(ys)
    out = struct.pack('>hhhhh', n_contours, x_min, y_min, x_max, y_max)
    for ep in end_pts:
        out += struct.pack('>H', ep)
    out += struct.pack('>H', 0)  # instructionLength 0
    # Flags, then x deltas, then y deltas. Simple encoding: every point
    # gets a full 16-bit signed delta; no repetition compression.
    flags = bytearray()
    xs_bytes = bytearray()
    ys_bytes = bytearray()
    px = py = 0
    for (x, y, on) in all_pts:
        dx = x - px
        dy = y - py
        px, py = x, y
        flag = 0x01 if on else 0x00
        if dx == 0:
            flag |= 0x10
        elif 0 < dx <= 255:
            flag |= 0x02 | 0x10
            xs_bytes.append(dx)
        elif -255 <= dx < 0:
            flag |= 0x02
            xs_bytes.append(-dx)
        else:
            xs_bytes += struct.pack('>h', dx)
        if dy == 0:
            flag |= 0x20
        elif 0 < dy <= 255:
            flag |= 0x04 | 0x20
            ys_bytes.append(dy)
        elif -255 <= dy < 0:
            flag |= 0x04
            ys_bytes.append(-dy)
        else:
            ys_bytes += struct.pack('>h', dy)
        flags.append(flag)
    out += bytes(flags) + bytes(xs_bytes) + bytes(ys_bytes)
    return out


def encode_composite_glyph(components):
    """Encode a composite glyph of (glyph_index, dx, dy) XY-translations."""
    out = None
    x_min = y_min = x_max = y_max = 0
    # Bounding box computed by the caller loop; here emit conservative box.
    header = struct.pack('>hhhhh', -1, x_min, y_min, x_max, y_max)
    body = b''
    for i, (glyph_index, dx, dy) in enumerate(components):
        flags = 0x0001 | 0x0002  # WORDS + XY values
        if i < len(components) - 1:
            flags |= 0x0020  # MORE_COMPONENTS
        body += struct.pack('>HHhh', flags, glyph_index, dx, dy)
    return header, body


def build_font():
    order = build_glyph_table_order()
    glyph_index = {name: i for i, name in enumerate(order)}
    # Build simple glyph bytes and measure composite boxes.
    simple_bytes = {}
    advances = {}
    for name in order:
        if name == 'e-acute':
            continue
        if name == 'acute':
            contours = acute_contours()
            simple_bytes[name] = encode_simple_glyph(contours)
            advances[name] = ADVANCE
            continue
        contours, advance = glyph_for(name)
        simple_bytes[name] = encode_simple_glyph(contours)
        advances[name] = advance
    # Composite 'e-acute': base 'e' at (0,0) plus acute centered above.
    comp = [(glyph_index['e'], 0, 0), (glyph_index['acute'], 0, 0)]
    # Composite bounding box: union of component boxes. Compute from the
    # simple glyph bytes headers.
    def bbox_of(data):
        if len(data) < 10:
            return (0, 0, 0, 0)
        _, x0, y0, x1, y1 = struct.unpack('>hhhhh', data[:10])
        return (x0, y0, x1, y1)
    e_box = bbox_of(simple_bytes['e'])
    a_box = bbox_of(simple_bytes['acute'])
    x_min = min(e_box[0], a_box[0])
    y_min = min(e_box[1], a_box[1])
    x_max = max(e_box[2], a_box[2])
    y_max = max(e_box[3], a_box[3])
    header, body = encode_composite_glyph(comp)
    header = struct.pack('>hhhhh', -1, x_min, y_min, x_max, y_max)
    simple_bytes['e-acute'] = header + body
    advances['e-acute'] = ADVANCE

    n_glyphs = len(order)
    # glyf + loca (long format).
    glyf = b''
    loca_offsets = []
    for name in order:
        loca_offsets.append(len(glyf))
        data = simple_bytes[name]
        glyf += data
        while len(glyf) % 4:
            glyf += b'\0'
    loca_offsets.append(len(glyf))
    loca = b''.join(struct.pack('>I', o) for o in loca_offsets)

    hmtx = b''.join(struct.pack('>Hh', advances[name], 0) for name in order)

    head = struct.pack(
        '>IIIIHHqqhhhhHHhhh',
        0x00010000, 0x00010000, 0, 0x5F0F3CF5, 0, UNITS_PER_EM,
        0, 0,  # zeroed dates: determinism
        0, 0, 1900, 1000,  # bbox conservative
        0, 8, 2, 1, 0,  # macStyle, lowestRecPPEM 8, dirHint 2, locaFormat long, glyphFormat 0
    )
    hhea = struct.pack(
        '>IhhhHhhhhhhhhhhhH',
        0x00010000, ASCENT, DESCENT, LINE_GAP, max(advances.values()), 0, 0, 1900,
        1, 0, 0, 0, 0, 0, 0, 0, n_glyphs,
    )
    maxp = struct.pack('>IH', 0x00010000, n_glyphs) + b'\0' * 26

    # cmap format 4 covering ASCII 32..126 plus U+00E9.
    mapping = {}
    for c in range(32, 127):
        mapping[c] = glyph_index[chr(c)]
    mapping[0xE9] = glyph_index['e-acute']
    mapping[0x05d0] = glyph_index['א']
    mapping[0x05d1] = glyph_index['ב']
    cmap4 = build_cmap4(mapping)
    cmap_header = struct.pack('>HH', 0, 1) + struct.pack('>HHI', 3, 1, 12)
    cmap = cmap_header + cmap4

    # kern format 0: single pair ('A','V') = -60.
    pair_key = (glyph_index['A'] << 16) | glyph_index['V']
    kern_sub = struct.pack('>HHHHHH', 0, 14 + 6, 1, 1, 0, 0)
    kern_sub += struct.pack('>IHh', pair_key, 0, -60)[:6]
    # Correct subtable layout: version, length, coverage, nPairs, then pairs.
    n_pairs = 1
    length = 6 + 8 + 6 * n_pairs
    kern_sub = struct.pack('>HH', 0, length) + struct.pack('>H', 1)
    kern_sub += struct.pack('>HHHH', n_pairs, 0, 0, 0)
    kern_sub += struct.pack('>IHh'.replace('I', 'I'), pair_key, 0, -60)[:0]  # placeholder
    kern_sub = kern_sub[:0] + struct.pack('>HH', 0, length) + struct.pack('>H', 1) \
        + struct.pack('>HHHH', n_pairs, 0, 0, 0) \
        + struct.pack('>HHh', glyph_index['A'], glyph_index['V'], -60)
    kern = struct.pack('>HH', 0, 1) + kern_sub

    # name table: family name in platform 3/1/0x409 UTF-16BE.
    family = 'Xenora Synthetic Test'
    utf16 = family.encode('utf-16-be')
    name_header = struct.pack('>HHH', 0, 1, 6 + 12 + 0)
    name_rec = struct.pack('>HHHHHH', 3, 1, 0x409, 1, len(utf16), 0)
    name = name_header + name_rec + utf16

    tables = {
        'cmap': cmap, 'glyf': glyf, 'head': head, 'hhea': hhea,
        'hmtx': hmtx, 'kern': kern, 'loca': loca, 'maxp': maxp, 'name': name,
        'GSUB': ligature_table(glyph_index), 'GPOS': pair_table(glyph_index),
    }
    return assemble_sfnt(tables)


def words(*values):
    return struct.pack('>' + 'H' * len(values), *(v & 0xffff for v in values))


def layout_table(feature_tag, lookup_type, subtable):
    # ScriptList with Latin default LangSys, single feature and lookup.
    scripts = words(1) + b'latn' + words(8) + words(4, 0, 0, 0xffff, 1, 0)
    features = words(1) + feature_tag + words(8) + words(0, 1, 0)
    lookups = words(1, 4, lookup_type, 0, 1, 8) + subtable
    return words(1, 0, 10, 10 + len(scripts), 10 + len(scripts) + len(features)) + scripts + features + lookups


def ligature_table(g):
    # OpenType LigatureSet order defines preference; ffi precedes fi.
    entries = [words(g['ffi'], 3, g['f'], g['i']),
               words(g['fi'], 2, g['i']), words(g['fl'], 2, g['l'])]
    offsets = []
    pos = 2 + 2 * len(entries)
    for entry in entries:
        offsets.append(pos)
        pos += len(entry)
    lig_set = words(len(entries), *offsets) + b''.join(entries)
    coverage = words(1, 1, g['f'])
    subtable = words(1, 8 + len(lig_set), 1, 8) + lig_set + coverage
    return layout_table(b'liga', 4, subtable)


def pair_table(g):
    # PairPos format 2: T in class 1, o in class 1; T/o xAdvance -80.
    # Class 0 contains all unlisted glyphs. AV remains legacy kern only.
    values = words(0, 0, 0, -80)
    coverage = words(1, 1, g['T'])
    left = words(1, g['T'], 1, 1)
    right = words(1, g['o'], 1, 1)
    subtable = words(2, 16 + len(values), 4, 0,
                     16 + len(values) + len(coverage),
                     16 + len(values) + len(coverage) + len(left), 2, 2)
    return layout_table(b'kern', 2, subtable + values + coverage + left + right)


def build_cmap4(mapping):
    """Format 4 cmap: one segment per contiguous codepoint run sharing a
    contiguous glyph id run is not guaranteed here, so emit one segment
    per contiguous codepoint range with an idRangeOffset glyph array."""
    cps = sorted(mapping)
    # Group contiguous codepoints.
    segments = []
    start = prev = cps[0]
    for cp in cps[1:]:
        if cp == prev + 1:
            prev = cp
        else:
            segments.append((start, prev))
            start = prev = cp
    segments.append((start, prev))
    segments.append((0xFFFF, 0xFFFF))  # required terminator
    n_seg = len(segments)
    seg_x2 = n_seg * 2
    # max power-of-2 <= n_seg
    pow2 = 1
    while pow2 * 2 <= n_seg:
        pow2 *= 2
    search_range = pow2 * 2
    entry_selector = pow2.bit_length() - 1
    range_shift = seg_x2 - search_range
    end_codes = []
    start_codes = []
    deltas = []
    range_offsets = []
    glyph_array = bytearray()
    for (lo, hi) in segments:
        end_codes.append(hi)
        start_codes.append(lo)
        if lo == 0xFFFF:
            deltas.append(1)  # maps 0xFFFF to 0
            range_offsets.append(0)
            continue
        # Use the glyph array for simplicity and uniformity.
        range_offsets_pos = len(range_offsets)
        # Offset in bytes from this idRangeOffset word to the glyph array
        # entries for this segment. Computed after array layout; use a
        # two-pass trick: store placeholder then fix.
        range_offsets.append(None)
        first_glyph_index_pos = len(glyph_array)
        for cp in range(lo, hi + 1):
            glyph_array += struct.pack('>H', mapping[cp])
        range_offsets[range_offsets_pos] = first_glyph_index_pos  # temporary
        deltas.append(0)
    # Compute real idRangeOffsets: the idRangeOffset array ends before the
    # glyph array. Offset for segment i measured from its own array slot.
    # layout: endCodes[n], pad, startCodes[n], idDelta[n], idRangeOffset[n], glyphs
    n = n_seg
    idrange_base = seg_x2 + 2 + seg_x2 + seg_x2  # offset of idRangeOffset[0] within subtable body after the 7 header u16s
    real_offsets = []
    for i, tmp in enumerate(range_offsets):
        if tmp is None or tmp == 0 and end_codes[i] == 0xFFFF:
            real_offsets.append(0)
            continue
        # Position of idRangeOffset[i] within the segment-counted layout,
        # relative to itself: (n - i) * 2 bytes to the end of the array,
        # then tmp bytes into the glyph array.
        real_offsets.append((n - i) * 2 + tmp)
    header = struct.pack(
        '>HHHHHHH', 4, 16 + seg_x2 * 4 + len(glyph_array),
        0, seg_x2, search_range, entry_selector, range_shift,
    )
    body = b''.join(struct.pack('>H', v) for v in end_codes)
    body += struct.pack('>H', 0)
    body += b''.join(struct.pack('>H', v) for v in start_codes)
    body += b''.join(struct.pack('>h', v) for v in deltas)
    body += b''.join(struct.pack('>H', v) for v in real_offsets)
    body += bytes(glyph_array)
    return header + body


def assemble_sfnt(tables):
    tags = sorted(tables)
    n = len(tags)
    pow2 = 1
    while pow2 * 2 <= n:
        pow2 *= 2
    search_range = pow2 * 16
    entry_selector = pow2.bit_length() - 1
    range_shift = n * 16 - search_range
    header = struct.pack('>IHHHH', 0x00010000, n, search_range, entry_selector, range_shift)
    offset = 12 + 16 * n
    records = b''
    body = b''
    entries = []
    for tag in tags:
        data = tables[tag]
        while len(body) % 4:
            body += b'\0'
        entries.append((tag, offset + len(body), len(data), data))
        body += data
    for tag, off, length, data in entries:
        checksum = table_checksum(data)
        records += tag.encode('ascii') + struct.pack('>III', checksum, off, length)
    font = header + records + body
    # checkSumAdjustment: set so total checksum is 0xB1B0AFBA.
    total = table_checksum(font + b'\0' * ((4 - len(font) % 4) % 4))
    adjustment = (0xB1B0AFBA - total) & 0xFFFFFFFF
    # Patch into the head table (bytes 8..12 of head).
    head_offset = next(off for tag, off, length, data in entries if tag == 'head')
    font = font[:head_offset + 8] + struct.pack('>I', adjustment) + font[head_offset + 12:]
    return font


def table_checksum(data):
    padded = data + b'\0' * ((4 - len(data) % 4) % 4)
    total = 0
    for i in range(0, len(padded), 4):
        total = (total + struct.unpack('>I', padded[i:i + 4])[0]) & 0xFFFFFFFF
    return total


def main():
    out_path = 'fixtures/fonts/xenora-synth.ttf'
    font = build_font()
    if '--check' in sys.argv:
        existing = open(out_path, 'rb').read()
        if existing != font:
            print('xenora-synth.ttf is stale; regenerate with generate_synthetic_ttf.py', file=sys.stderr)
            return 1
        print('xenora-synth.ttf is reproducible')
        return 0
    with open(out_path, 'wb') as f:
        f.write(font)
    print(f'wrote {out_path} ({len(font)} bytes)')
    return 0


if __name__ == '__main__':
    sys.exit(main())
