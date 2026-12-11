#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent analytical fixtures for flattened polygon and brush operations."""
from pathlib import Path
import argparse
import math

def oracle():
    # L-shaped polygon: six by six square with a four by four upper-right cut.
    # Square [1,5] x [1,5]: overlap is area of two strips minus their crossing.
    l_area = 6 * 6 - 4 * 4
    square = 4 * 4
    overlap = 4 + 4 - 1
    # Ring is outer square less concentric two by two inner square.
    ring = 36 - 4
    # Radial ellipse centered at (4.5,4.5), origin shifted to (6.5,4.5).
    # Along the horizontal ray to the left the ellipse boundary is x=0.5.
    # Straight horizontal ray distance ratio yields the exact channel.
    radial = [int(255 * (6.5 - x) / 6 + 0.5) for x in [6.5, 5.5, 3.5, 0.5]]
    return "\n".join((
        f"areas={l_area},{square},{l_area+square-overlap},{overlap},{l_area+square-2*overlap},{l_area-overlap}",
        f"ring={ring}",
        "radial=" + ",".join(map(str, radial)),
        f"ellipse_area={math.pi*12:.15f}",
    )) + "\n"

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    path = Path(__file__).with_name("render2d_oracle.txt")
    data = oracle()
    if args.check:
        if path.read_text() != data:
            raise SystemExit("oracle vectors differ")
    else:
        path.write_text(data)
