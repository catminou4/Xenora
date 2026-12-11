#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Original structured-UAV variant of Xenora's synthetic SM5 compute fixture."""
import argparse
from pathlib import Path
import runpy

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def bytecode():
    assembler = runpy.run_path(str(ROOT / "fixtures/dxbc/generate.py"))
    op = assembler["OP"]
    op.update(dcl_uav_structured=158, store_structured=168)
    inst = assembler["inst"]
    operand = assembler["operand"]
    imm = assembler["imm"]
    code = []
    for instruction in assembler["compute_program"]():
        if instruction[0] & 0x7ff == op["dcl_uav_raw"]:
            instruction = inst("dcl_uav_structured", operand("u", 0, mask="xyzw"), [4])
        elif instruction[0] & 0x7ff == op["store_raw"] and instruction[1] >> 12 & 0xff == 30:
            instruction = inst("store_structured", operand("u", 0, mask="x"),
                               operand("tid", scalar="x"), imm(0), operand("r", 5, scalar="x"))
        code.append(instruction)
    reflection = assembler["reflection"](
        0x43530500, [("Constants", 16, [("Bias", 0, 4, 0, 19, 1)])],
        [("Constants", 0, 0, 0, 0, 0, 1, 0),
         ("Words", 5, 6, 1, 4, 0, 1, 0),
         ("Output", 6, 6, 1, 4, 0, 1, 0)]
    )
    signature = assembler["signature"]([])
    return assembler["container"]([
        ("RDEF", reflection), ("ISGN", signature), ("OSGN", signature),
        ("SHEX", assembler["shader"](5, code)),
        ("STAT", assembler["statistics"](code, 6))
    ])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = bytecode()
    path = HERE / "structured-compute.dxbc"
    if args.check:
        if path.read_bytes() != data:
            raise SystemExit("structured-compute.dxbc differs from original assembly")
    else:
        path.write_bytes(data)


if __name__ == "__main__":
    main()
