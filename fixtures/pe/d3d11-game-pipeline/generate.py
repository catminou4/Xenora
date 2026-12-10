#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Assemble the original SM5 shaders for the multi-pass guest witness."""
import argparse
from pathlib import Path
import runpy

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]


def fixtures():
    a = runpy.run_path(str(ROOT / "fixtures/dxbc/generate.py"))
    a["OP"].update(add=0, deriv_rtx=11, deriv_rty=12, ftou=28, ge=29, imad=35,
                   ld=45, movc=55, or_=60, sample_c_lz=71, sample_l=72, ult=79, uge=80, ushr=85, xor=87,
                   dcl_input_sgv=96, bufinfo=121, dcl_uav_structured=158, dcl_resource_raw=161, store_structured=168,
                   imm_atomic_alloc=178, imm_atomic_iadd=180)
    a["KIND"].update(lid_flat=36)
    inst = a["inst"]
    operand = a["operand"]
    imm = a["imm"]
    imm_float = a["imm_float"]
    dst = lambda kind, index, mask="xyzw": operand(kind, index, mask=mask)
    scalar = lambda kind, index, channel="x": operand(kind, index, scalar=channel)
    tid = lambda channel: operand("tid", scalar=channel)
    local = [1 | (a["KIND"]["lid_flat"] << 12)]
    # A single invocation increments an order-preserving hidden UAV counter
    # twice. Preserve both original counts in the first two-DWORD record.
    counter = [
        inst("dcl_uav_structured", dst("u", 1), [8], control=0x00800000),
        inst("dcl_thread_group", [1, 1, 1]),
        inst("dcl_temps", [1]),
        inst("mov", dst("r", 0, "y"), imm(0)),
        inst("imm_atomic_alloc", dst("r", 0, "x"), dst("u", 1)),
        inst("store_structured", dst("u", 1, "x"), scalar("r", 0, "y"), imm(0), scalar("r", 0)),
        inst("imm_atomic_alloc", dst("r", 0, "x"), dst("u", 1)),
        inst("store_structured", dst("u", 1, "x"), scalar("r", 0, "y"), imm(4), scalar("r", 0)),
        inst("ret"),
    ]
    compute = [
        inst("dcl_constant_buffer", operand("cb", 7, 1, mask="xyzw")),
        inst("dcl_resource_structured", dst("t", 2), [4]),
        inst("dcl_uav_structured", dst("u", 0), [4]),
        inst("dcl_uav_structured", dst("u", 3), [4]),
        inst("dcl_uav_structured", dst("u", 7), [4]),
        inst("dcl_tgsm_raw", dst("g", 0), [4]),
        inst("dcl_input", operand("tid", mask="xyz")),
        inst("dcl_input", local),
        inst("dcl_thread_group", [2, 2, 2]),
        inst("dcl_temps", [5]),
        inst("ieq", dst("r", 0, "x"), local, imm(0)),
        inst("if", scalar("r", 0), control=a["NZ"]),
        inst("mov", dst("r", 0, "y"), imm(0)),
        inst("store_raw", dst("g", 0, "x"), imm(0), scalar("r", 0, "y")),
        inst("endif"),
        inst("sync", control=0x1800),
        inst("iadd", dst("r", 0, "x"), local, imm(1)),
        inst("atomic_iadd", dst("g", 0, "x"), imm(0), scalar("r", 0)),
        inst("sync", control=0x1800),
        inst("ld_raw", dst("r", 1, "x"), imm(0), scalar("g", 0)),
        inst("iadd", dst("r", 1, "x"), scalar("r", 1), local),
        # Dispatch 2x1x2 groups of 2x2x2 lanes. Row-major index.
        inst("imad", dst("r", 2, "x"), tid("z"), imm(8), tid("x")),
        inst("imad", dst("r", 2, "x"), tid("y"), imm(4), scalar("r", 2)),
        inst("store_structured", dst("u", 0, "x"), scalar("r", 2),
             imm(0), scalar("r", 1)),
        # A second independent UAV uses t2 and b7 as well as the TGSM sum.
        inst("ld_structured", dst("r", 0, "x"), scalar("r", 2),
             imm(0), scalar("t", 2)),
        inst("iadd", dst("r", 0, "x"), scalar("r", 0),
             operand("cb", 7, 0, scalar="x")),
        inst("iadd", dst("r", 0, "x"), scalar("r", 0), scalar("r", 1)),
        inst("store_structured", dst("u", 7, "x"), scalar("r", 2),
             imm(0), scalar("r", 0)),
        # u3 is a packed float4 instance stream. Each lane owns one
        # component. Record zero is skipped by StartInstanceLocation,
        # records 1..4 contain quadrant offset and parity colors.
        inst("ushr", dst("r", 3, "x"), scalar("r", 2), imm(2)),
        inst("and", dst("r", 3, "y"), scalar("r", 2), imm(3)),
        inst("iadd", dst("r", 3, "z"), scalar("r", 3, "x"), imm(-1)),
        inst("and", dst("r", 4, "x"), scalar("r", 3, "z"), imm(1)),
        inst("ushr", dst("r", 4, "y"), scalar("r", 3, "z"), imm(1)),
        inst("and", dst("r", 4, "y"), scalar("r", 4, "y"), imm(1)),
        inst("xor", dst("r", 4, "z"), scalar("r", 4, "x"), scalar("r", 4, "y")),
        inst("mov", dst("r", 0, "x"), imm(1)),
        inst("ieq", dst("r", 0, "y"), scalar("r", 3, "y"), imm(0)),
        inst("movc", dst("r", 0, "x"), scalar("r", 0, "y"), scalar("r", 4, "x"), scalar("r", 0)),
        inst("ieq", dst("r", 0, "y"), scalar("r", 3, "y"), imm(1)),
        inst("movc", dst("r", 0, "x"), scalar("r", 0, "y"), scalar("r", 4, "y"), scalar("r", 0)),
        inst("ieq", dst("r", 0, "y"), scalar("r", 3, "y"), imm(2)),
        inst("movc", dst("r", 0, "x"), scalar("r", 0, "y"), scalar("r", 4, "z"), scalar("r", 0)),
        inst("uge", dst("r", 0, "y"), scalar("r", 3, "x"), imm(1)),
        inst("ult", dst("r", 0, "z"), scalar("r", 3, "x"), imm(5)),
        inst("and", dst("r", 0, "y"), scalar("r", 0, "y"), scalar("r", 0, "z")),
        inst("and", dst("r", 0, "x"), scalar("r", 0, "x"), scalar("r", 0, "y")),
        inst("mov", dst("r", 0, "w"), imm_float(0)),
        inst("movc", dst("r", 0, "x"), scalar("r", 0), imm_float(1), scalar("r", 0, "w")),
        inst("store_structured", dst("u", 3, "x"), scalar("r", 2), imm(0), scalar("r", 0)),
        inst("ret"),
    ]
    vertex = [
        inst("dcl_constant_buffer", operand("cb", 7, 1, mask="xyzw")),
        inst("dcl_input", dst("v", 0)),
        inst("dcl_input", dst("v", 1)),
        inst("dcl_input_sgv", dst("v", 6, "x"), [8]), # SV_InstanceID
        inst("dcl_input_sgv", dst("v", 7, "x"), [6]), # SV_VertexID
        inst("dcl_output_siv", dst("o", 0), [1]),
        inst("dcl_output", dst("o", 1)),
        inst("dcl_temps", [2]),
        inst("add", dst("r", 0, "x"), scalar("v", 0), scalar("v", 1)),
        inst("mad", dst("r", 0, "y"), scalar("v", 1, "y"), imm_float(-1),
             scalar("v", 0, "y")),
        inst("mov", dst("o", 0, "xy"), operand("r", 0)),
        inst("mov", dst("o", 0, "zw"), operand("v", 0)),
        # Global screen UVs for the ordinary and shadow texture. Both are
        # affine; translation is determined by the per-instance stream.
        inst("mov", dst("r", 1), operand("cb", 7, 0)),
        inst("mad", dst("o", 1, "x"), scalar("r", 0, "x"), scalar("r", 1, "x"), scalar("r", 1, "y")),
        inst("mad", dst("o", 1, "y"), scalar("r", 0, "y"), scalar("r", 1, "z"), scalar("r", 1, "y")),
        # InstanceID is draw-local, independent of StartInstanceLocation.
        inst("ieq", dst("r", 1, "x"), scalar("v", 6), imm(1)),
        inst("ieq", dst("r", 1, "y"), scalar("v", 6), imm(2)),
        inst("or_", dst("r", 1, "x"), scalar("r", 1, "x"), scalar("r", 1, "y")),
        inst("movc", dst("o", 1, "z"), scalar("r", 1, "x"), scalar("v", 1, "z"), imm_float(0)),
        # Indexed VertexID excludes BaseVertexLocation. All four raw
        # indices must remain below 4, including the last corner.
        inst("ult", dst("r", 1, "y"), scalar("v", 7), imm(4)),
        inst("mov", dst("r", 1, "z"), imm_float(0)),
        inst("movc", dst("o", 1, "w"), scalar("r", 1, "y"), imm_float(1), scalar("r", 1, "z")),
        inst("ret"),
    ]
    mrt = [
        inst("dcl_constant_buffer", operand("cb", 6, 1, mask="xyzw")),
        inst("dcl_resource", dst("t", 2), [0x5555], control=3 << 11),
        inst("dcl_resource", dst("t", 7), [0x5555], control=3 << 11),
        inst("dcl_sampler", operand("s", 1, none=True), control=1 << 11),
        inst("dcl_sampler", operand("s", 5, none=True)),
        inst("dcl_input_ps", dst("v", 0), control=4 << 11),
        inst("dcl_output", dst("o", 0)),
        inst("dcl_output", dst("o", 1)),
        inst("dcl_temps", [3]),
        inst("ge", dst("r", 0, "x"), scalar("v", 0, "x"), imm_float(.5)),
        inst("ge", dst("r", 0, "y"), scalar("v", 0, "y"), imm_float(.5)),
        inst("mov", dst("r", 0, "z"), imm_float(0)),
        inst("movc", dst("o", 0, "x"), scalar("r", 0, "x"), imm_float(1), scalar("r", 0, "z")),
        inst("movc", dst("o", 0, "y"), scalar("r", 0, "y"), imm_float(1), scalar("r", 0, "z")),
        inst("mov", dst("o", 0, "zw"), operand("v", 0)),
        # The sum of derivatives (1/128 each) times 16 gives .25; the
        # guest sampler bias adds .75 before selecting mip 1.
        inst("deriv_rtx", dst("r", 0, "z"), scalar("v", 0, "x")),
        inst("deriv_rty", dst("r", 0, "w"), scalar("v", 0, "y")),
        inst("add", dst("r", 0, "z"), scalar("r", 0, "z"), scalar("r", 0, "w")),
        inst("mul", dst("r", 0, "z"), scalar("r", 0, "z"), operand("cb", 6, 0, scalar="y")),
        inst("sample_l", dst("r", 1), operand("v", 0), operand("t", 2),
             operand("s", 5, none=True), scalar("r", 0, "z")),
        inst("sample_c_lz", dst("r", 2), operand("v", 0), operand("t", 7, swizzle="xxxx"),
             operand("s", 1, none=True), operand("cb", 6, 0, scalar="x")),
        inst("mov", dst("o", 1, "x"), scalar("r", 2, "x")),
        inst("mov", dst("o", 1, "y"), imm_float(1)), # independent blend mask preserves green
        inst("mov", dst("r", 0), operand("cb", 6, 0)),
        inst("mad", dst("o", 1, "z"), scalar("v", 0, "z"), scalar("r", 0, "z"), scalar("r", 0, "w")),
        inst("mov", dst("o", 1, "w"), scalar("r", 1, "w")),
        inst("ret"),
    ]
    post = [
        inst("dcl_resource", dst("t", 0), [0x5555], control=3 << 11),
        inst("dcl_sampler", operand("s", 0, none=True)),
        inst("dcl_input_ps", dst("v", 0), control=2 << 11),
        inst("dcl_output", dst("o", 0)),
        inst("sample", dst("o", 0), operand("v", 0), operand("t", 0),
             operand("s", 0, none=True)),
        inst("ret"),
    ]

    # Distinct textures and read-only buffer views at the same slots in
    # both graphics stages. The vertex reads mip one and a raw subrange.
    # The pixel adds a structured subrange and its own texture sample.
    stage_vertex = [
        inst("dcl_resource", dst("t", 5), [0x5555], control=1 << 11),
        inst("dcl_resource", dst("t", 6), [0x5555], control=3 << 11),
        inst("dcl_resource_raw", dst("t", 7)),
        inst("dcl_sampler", operand("s", 3, none=True)),
        inst("dcl_input", dst("v", 0)),
        inst("dcl_output_siv", dst("o", 0), [1]),
        inst("dcl_output", dst("o", 1)),
        inst("dcl_output", dst("o", 2)),
        inst("dcl_temps", [2]),
        inst("mov", dst("o", 0), operand("v", 0)),
        inst("mov", dst("r", 0), imm_float(.5)),
        inst("sample_l", dst("r", 0), operand("r", 0), operand("t", 6),
             operand("s", 3, none=True), imm_float(1)),
        inst("ld_raw", dst("r", 1), imm(0), operand("t", 7)),
        inst("add", dst("r", 1), operand("r", 0), operand("r", 1)),
        inst("ld", dst("r", 0, "x"), imm(0), scalar("t", 5)),
        inst("add", dst("r", 1, "x"), scalar("r", 1, "x"), scalar("r", 0, "x")),
        inst("mov", dst("o", 1), operand("r", 1)),
        # Fullscreen triangle, viewport 128x128: position-derived varying
        # reaches exact half-integer pixel coordinates at every sample.
        inst("mov", dst("r", 0, "y"), imm_float(64)),
        inst("mad", dst("o", 2, "x"), scalar("v", 0, "x"), scalar("r", 0, "y"), imm_float(64)),
        inst("mad", dst("o", 2, "y"), scalar("v", 0, "y"), imm_float(-64), scalar("r", 0, "y")),
        inst("mov", dst("o", 2, "zw"), imm_float(0)),
        inst("ret"),
    ]
    stage_pixel = [
        inst("dcl_resource", dst("t", 5), [0x4444], control=1 << 11),
        inst("dcl_resource", dst("t", 6), [0x5555], control=3 << 11),
        inst("dcl_resource_structured", dst("t", 7), [20]),
        inst("dcl_uav_raw", dst("u", 1)),
        inst("dcl_uav_structured", dst("u", 2), [8]),
        inst("dcl_sampler", operand("s", 3, none=True)),
        inst("dcl_input_ps", dst("v", 0), control=1 << 11),
        inst("dcl_input_ps", dst("v", 1), control=4 << 11),
        inst("dcl_output", dst("o", 0)),
        inst("dcl_temps", [5]),
        inst("mov", dst("r", 0), imm_float(.5)),
        inst("sample_l", dst("r", 0), operand("r", 0), operand("t", 6),
             operand("s", 3, none=True), imm_float(0)),
        inst("mov", dst("r", 1, "x"), imm(4)),
        inst("ld_structured", dst("r", 1), imm(0), scalar("r", 1, "x"), operand("t", 7)),
        inst("add", dst("r", 0), operand("r", 0), operand("r", 1)),
        inst("add", dst("o", 0), operand("v", 0), operand("r", 0)),
        # Each covered pixel owns one raw word and one structured record.
        inst("ftou", dst("r", 2, "xy"), operand("v", 1)),
        inst("imad", dst("r", 3, "x"), scalar("r", 2, "y"),
             imm(128), scalar("r", 2, "x")),
        inst("ishl", dst("r", 3, "y"), scalar("r", 3, "x"), imm(2)),
        inst("store_raw", dst("u", 1, "x"), scalar("r", 3, "y"), scalar("r", 3, "x")),
        inst("mov", dst("r", 4, "x"), scalar("r", 3, "x")),
        inst("mov", dst("r", 4, "yzw"), imm(0)),
        # Typed t5 contributes six or seven and bufinfo reports one element.
        inst("ld", dst("r", 0, "x"), imm(0), scalar("t", 5)),
        inst("bufinfo", dst("r", 0, "y"), dst("t", 5)),
        inst("iadd", dst("r", 0, "x"), scalar("r", 0, "x"), scalar("r", 0, "y")),
        inst("imm_atomic_iadd", dst("r", 2, "z"), dst("u", 2, "x"),
             operand("r", 4), scalar("r", 0, "x")),
        inst("store_structured", dst("u", 2, "x"), scalar("r", 3, "x"),
             imm(4), scalar("r", 2, "z")),
        inst("ret"),
    ]

    sampled_compute = [
        inst("dcl_resource", dst("t", 6), [0x5555], control=3 << 11),
        inst("dcl_sampler", operand("s", 3, none=True)),
        inst("dcl_uav_raw", dst("u", 0)),
        inst("dcl_thread_group", [1, 1, 1]),
        inst("dcl_temps", [1]),
        inst("mov", dst("r", 0), imm_float(.5)),
        inst("sample_l", dst("r", 0), operand("r", 0), operand("t", 6),
             operand("s", 3, none=True), imm_float(1)),
        inst("store_raw", dst("u", 0), imm(0), operand("r", 0)),
        inst("ret"),
    ]

    def container(stage, code, inputs, outputs, temps):
        return a["container"]([
            ("ISGN", a["signature"](inputs)),
            ("OSGN", a["signature"](outputs)),
            ("SHEX", a["shader"](stage, code)),
            ("STAT", a["statistics"](code, temps)),
        ])

    position = ("POSITION", 0, 0, 3, 0, 15, 15)
    instance = ("TEXCOORD", 0, 0, 3, 1, 15, 15)
    instance_id = ("SV_InstanceID", 0, 8, 1, 6, 1, 1)
    vertex_id = ("SV_VertexID", 0, 6, 1, 7, 1, 1)
    sv_position = ("SV_Position", 0, 1, 3, 0, 15, 0)
    vertex_varying = ("TEXCOORD", 0, 0, 3, 1, 15, 0)
    pixel_varying = ("TEXCOORD", 0, 0, 3, 0, 15, 15)
    vertex_index_varying = ("TEXCOORD", 1, 0, 3, 2, 15, 0)
    pixel_index_varying = ("TEXCOORD", 1, 0, 3, 1, 15, 15)
    target0 = ("SV_Target", 0, 64, 3, 0, 15, 0)
    target1 = ("SV_Target", 1, 64, 3, 1, 15, 0)
    return {
        "compute.dxbc": container(5, compute, [], [], 5),
        "counter.dxbc": container(5, counter, [], [], 1),
        "vertex.dxbc": container(1, vertex, [position, instance, instance_id, vertex_id],
                                 [sv_position, vertex_varying], 2),
        "mrt.dxbc": container(0, mrt, [pixel_varying], [target0, target1], 3),
        "post.dxbc": container(0, post, [pixel_varying], [target0], 0),
        "depth.dxbc": container(0, [inst("ret")], [], [], 0),
        "sample-compute.dxbc": container(5, sampled_compute, [], [], 1),
        "stage-vertex.dxbc": container(1, stage_vertex, [position],
                                       [sv_position, vertex_varying, vertex_index_varying], 2),
        "stage-pixel.dxbc": container(0, stage_pixel, [pixel_varying, pixel_index_varying], [target0], 5),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for name, data in fixtures().items():
        path = HERE / name
        if args.check:
            if path.read_bytes() != data:
                raise SystemExit(f"{name}: differs from original assembly")
        else:
            path.write_bytes(data)
        print(f"{name}: {len(data)} bytes, checksum {data[4:20].hex()}")


if __name__ == "__main__":
    main()
