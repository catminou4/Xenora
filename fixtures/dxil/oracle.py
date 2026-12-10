#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent semantic oracle for the original bounded DXIL witnesses.

The Rust example emits only implementation outputs. This script derives every
expected value here from the public arithmetic/raster rules and the documented
fixture input contract, then compares complete arrays exactly.
"""

import json
import math
import struct
import subprocess
import sys
from pathlib import Path

WIDTH = HEIGHT = 8
CLEAR = [19, 37, 73, 255]
WAVE_SIZE = 32
PACKED_A = 0x80FF017F
PACKED_B = 0x7FFF8001


def fail(message):
    raise AssertionError(message)


def require(condition, message):
    if not condition:
        fail(message)


def f32(value):
    return struct.unpack("<f", struct.pack("<f", value))[0]


def f32_bits(value):
    return struct.unpack("<I", struct.pack("<f", value))[0]


def edge(a, b, p):
    return (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])


def unorm8(value):
    value = min(1.0, max(0.0, value))
    if not math.isfinite(value):
        fail("nonfinite color in oracle")
    return int(round(value * 255.0))


def expected_meshlet(group_x, culled):
    positions = [
        (-0.75, -0.75),
        (0.0, 0.75),
        (0.75, -0.75),
    ]
    shades = [0.25, 0.5, 0.75]
    vertices = []
    for vertex, ((x, y), shade) in enumerate(zip(positions, shades)):
        del vertex
        vertices.append([
            [f32_bits(x), f32_bits(y), f32_bits(0.5), f32_bits(1.0)],
            [f32_bits(shade), f32_bits(shade), f32_bits(shade), f32_bits(1.0)],
        ])
    cull_word = 1 if culled else 0
    return {
        "group": [group_x, 0, 0],
        "vertices": vertices,
        "primitives": [[[1, 0, 0, 0], [cull_word, 0, 0, 0]]],
        "indices": [[0, 1, 2]],
        "culled": [culled],
    }


def check_meshlets(actual, culled):
    require(len(actual) == 2, f"expected two meshlets, got {len(actual)}")
    for group_x, meshlet in enumerate(actual):
        expected = expected_meshlet(group_x, culled)
        require(meshlet == expected, f"meshlet {group_x} mismatch")


def expected_multi_meshlet(group_x):
    positions = [
        (-0.9, -0.7),
        (-0.55, 0.7),
        (-0.2, -0.7),
        (0.2, -0.7),
        (0.55, 0.7),
        (0.9, -0.7),
    ]
    shades = [0.25, 0.5, 0.75, 0.75, 0.5, 0.25]
    vertices = []
    for (x, y), shade in zip(positions, shades):
        vertices.append([
            [f32_bits(x), f32_bits(y), f32_bits(0.5), f32_bits(1.0)],
            [f32_bits(shade), f32_bits(shade), f32_bits(shade), f32_bits(1.0)],
        ])
    # The two mesh threadgroups receive the same amplification payload. Within
    # each meshlet, however, primitive zero has ID 1 and primitive one ID 2.
    return {
        "group": [group_x, 0, 0],
        "vertices": vertices,
        "primitives": [
            [[1, 0, 0, 0], [1 if group_x != 0 else 0, 0, 0, 0]],
            [[2, 0, 0, 0], [1 if group_x == 0 else 0, 0, 0, 0]],
        ],
        "indices": [[0, 1, 2], [3, 4, 5]],
        "culled": [group_x != 0, group_x == 0],
    }


def check_multi_meshlets(actual):
    require(len(actual) == 2, f"expected two multi-primitive meshlets, got {len(actual)}")
    for group_x, meshlet in enumerate(actual):
        expected = expected_multi_meshlet(group_x)
        require(meshlet == expected, f"multi-primitive meshlet {group_x} mismatch")


def rasterize_triangles(triangles, primitive=False):
    image = CLEAR * (WIDTH * HEIGHT)
    depth_buffer = [math.inf] * (WIDTH * HEIGHT)
    for triangle in triangles:
        clip = triangle["clip"]
        shade = triangle["shade"]
        screen = [
            [(p[0] / p[3] + 1.0) * WIDTH / 2.0, (1.0 - p[1] / p[3]) * HEIGHT / 2.0]
            for p in clip
        ]
        area = edge(screen[0], screen[1], screen[2])
        require(area != 0.0, "oracle triangle is degenerate")
        for y in range(HEIGHT):
            for x in range(WIDTH):
                point = [x + 0.5, y + 0.5]
                edges = [
                    edge(screen[1], screen[2], point),
                    edge(screen[2], screen[0], point),
                    edge(screen[0], screen[1], point),
                ]
                inside = True
                for index, value in enumerate(edges):
                    if value * area > 0.0:
                        continue
                    if value != 0.0:
                        inside = False
                        break
                    a = screen[(index + 1) % 3]
                    b = screen[(index + 2) % 3]
                    if area < 0.0:
                        a, b = b, a
                    if not (b[1] < a[1] or (b[1] == a[1] and b[0] > a[0])):
                        inside = False
                        break
                if not inside:
                    continue
                bary = [value / area for value in edges]
                denominator = sum(bary[i] / clip[i][3] for i in range(3))
                depth = sum(bary[i] * clip[i][2] / clip[i][3] for i in range(3)) / denominator
                pixel = y * WIDTH + x
                if depth >= depth_buffer[pixel]:
                    continue
                value = sum(bary[i] * shade[i] / clip[i][3] for i in range(3)) / denominator
                byte = unorm8(f32(value))
                if primitive:
                    # The pixel fixture multiplies SV_PrimitiveID by exactly
                    # 0.25 so IDs 1, 2 and 3 remain distinct in UNORM8.
                    red = unorm8(f32(f32(float(triangle["primitive_id"])) * f32(0.25)))
                    image[pixel * 4:pixel * 4 + 4] = [red, byte, byte, 255]
                else:
                    image[pixel * 4:pixel * 4 + 4] = [byte, byte, byte, 255]
                depth_buffer[pixel] = depth
    return image


def make_triangle(positions, shades, primitive_id):
    return {
        "clip": [[x, y, 0.5, 1.0] for x, y in positions],
        "shade": shades,
        "primitive_id": primitive_id,
    }


def raster_image(primitive=False):
    positions = [(-0.75, -0.75), (0.0, 0.75), (0.75, -0.75)]
    return rasterize_triangles(
        [make_triangle(positions, [0.25, 0.5, 0.75], 1)],
        primitive,
    )


def multi_raster_image():
    left = [(-0.9, -0.7), (-0.55, 0.7), (-0.2, -0.7)]
    right = [(0.2, -0.7), (0.55, 0.7), (0.9, -0.7)]
    triangles = [
        make_triangle(left, [0.25, 0.5, 0.75], 1),
        make_triangle(right, [0.75, 0.5, 0.25], 2),
    ]
    # Mesh group zero culls the right primitive and mesh group one culls the
    # left primitive. The visible result is exactly one copy of each triangle.
    return rasterize_triangles(triangles, True)


def expected_select_meshlet(slot):
    expected = expected_multi_meshlet(slot)
    base = slot + 1
    expected["group"] = [0, 0, 0]
    expected["primitives"] = [
        [[base, 0, 0, 0], [1 if slot != 0 else 0, 0, 0, 0]],
        [[base + 1, 0, 0, 0], [1 if slot == 0 else 0, 0, 0, 0]],
    ]
    expected["culled"] = [slot != 0, slot == 0]
    return expected


def check_select_meshlets(actual):
    require(len(actual) == 2, f"expected two surviving payload-select meshlets, got {len(actual)}")
    for slot, meshlet in enumerate(actual):
        require(meshlet == expected_select_meshlet(slot), f"payload-select meshlet {slot} mismatch")


def select_raster_image():
    left = [(-0.9, -0.7), (-0.55, 0.7), (-0.2, -0.7)]
    right = [(0.2, -0.7), (0.55, 0.7), (0.9, -0.7)]
    return rasterize_triangles([
        make_triangle(left, [0.25, 0.5, 0.75], 1),
        make_triangle(right, [0.75, 0.5, 0.25], 3),
    ], True)

def s8(value):
    return value - 256 if value >= 128 else value


def dot4(signed, lane):
    total = 100 + lane
    for byte in range(4):
        a = (PACKED_A >> (8 * byte)) & 0xFF
        b = (PACKED_B >> (8 * byte)) & 0xFF
        if signed:
            a = s8(a)
            b = s8(b)
        total = (total + a * b) & 0xFFFFFFFF
    return total


def expected_sm66_words():
    words = []
    for lane in range(WAVE_SIZE):
        words.extend([
            dot4(True, lane),
            dot4(False, lane),
            1 << lane,
            lane * (lane - 1) // 2,
            lane,
            lane,
            0,
            lane,
        ])
    words.extend([0] * (1030 - len(words)))
    words[1024] = WAVE_SIZE
    words[1026] = WAVE_SIZE
    words[1027] = 0
    return words


def load_witness(root, arguments):
    if arguments.input:
        return json.loads(Path(arguments.input).read_text())
    command = ["cargo", "run", "-q", "-p", "xenora-dxil", "--example", "oracle_witness"]
    result = subprocess.run(command, cwd=root, check=False, capture_output=True, text=True)
    if result.returncode != 0:
        sys.stderr.write(result.stderr)
        fail(f"witness emitter failed with exit {result.returncode}")
    return json.loads(result.stdout)


def check(data):
    check_meshlets(data["meshlets"], False)
    check_meshlets(data["cull_meshlets"], True)
    expected_image = raster_image()
    require(data["image"] == expected_image, "mesh raster image mismatch")
    require(
        data["primitive_image"] == raster_image(True),
        "flat primitive-attribute raster image mismatch",
    )
    check_multi_meshlets(data["multi_meshlets"])
    check_select_meshlets(data["select_meshlets"])
    require(
        data["select_image"] == select_raster_image(),
        "payload-select varying flat-attribute raster image mismatch",
    )
    require(
        data["multi_primitive_image"] == multi_raster_image(),
        "multi-primitive varying flat-attribute raster image mismatch",
    )
    require(
        data["cull_image"] == CLEAR * (WIDTH * HEIGHT),
        "SV_CullPrimitive image is not exactly the clear color",
    )
    require(data["sm66_words"] == expected_sm66_words(), "SM6.6 output words mismatch")
    covered = sum(
        1 for pixel in range(WIDTH * HEIGHT)
        if expected_image[pixel * 4:pixel * 4 + 4] != CLEAR
    )
    require(covered == 18, f"oracle expected 18 covered pixels, got {covered}")
    print(
        "independent DXIL oracle passed: 2+2 meshlets, "
        f"{covered} rasterized pixels, perspective/per-primitive flat interpolation, "
        "culling, dot4/atomics/waveMatch"
    )


def main():
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", nargs="?", help="optional oracle_witness JSON output")
    parser.add_argument("--check", action="store_true", help="run and verify the witness (default)")
    arguments = parser.parse_args()
    del arguments.check
    root = Path(__file__).resolve().parents[2]
    check(load_witness(root, arguments))


if __name__ == "__main__":
    main()
