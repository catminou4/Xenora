#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Original Shader Model 5.0 fixtures assembled from public token definitions.

The token numbers and layout follow Microsoft's public
d3d12TokenizedProgramFormat.hpp. The checksum uses RFC 1321 compression and
the publicly documented Microsoft retail DXBC final block format.
"""
import argparse
import math
from pathlib import Path
import struct

HERE = Path(__file__).resolve().parent
MASK = 0xffffffff

OP = {
    "and": 1, "breakc": 3, "discard": 13, "endif": 21, "endloop": 22,
    "iadd": 30, "if": 31, "ieq": 32, "ige": 33, "ishl": 41, "loop": 48,
    "lt": 49, "mad": 50, "mov": 54, "mul": 56, "ret": 62, "sample": 69,
    "dcl_resource": 88, "dcl_constant_buffer": 89, "dcl_sampler": 90,
    "dcl_input": 95, "dcl_input_ps": 98, "dcl_output": 101,
    "dcl_output_siv": 103, "dcl_temps": 104, "dcl_global_flags": 106,
    "dcl_thread_group": 155, "dcl_uav_raw": 157, "dcl_tgsm_raw": 159,
    "dcl_resource_structured": 162, "ld_raw": 165, "store_raw": 166,
    "ld_structured": 167, "atomic_iadd": 173, "sync": 190,
}
KIND = {"r": 0, "v": 1, "o": 2, "imm": 4, "s": 6, "t": 7,
        "cb": 8, "u": 30, "g": 31, "tid": 32, "gid": 33, "lid": 34}
NZ = 1 << 18


def words(*values):
    return struct.pack("<" + "I" * len(values), *values)


def f32(value):
    return struct.unpack("<I", struct.pack("<f", value))[0]


def operand(kind, *indexes, mask=None, swizzle="xyzw", scalar=None, none=False):
    token = (KIND[kind] << 12) | (len(indexes) << 20)
    if not none:
        token |= 2  # four components
        if mask is not None:
            token |= sum(1 << (4 + "xyzw".index(c)) for c in mask)
        elif scalar is not None:
            token |= 8 | ("xyzw".index(scalar) << 4)
        else:
            token |= 4 | sum("xyzw".index(c) << (4 + 2*i) for i, c in enumerate(swizzle))
    return [token, *indexes]


def imm(value):
    return [1 | KIND["imm"] << 12, value & MASK]


def imm_float(value):
    return imm(f32(value))


def inst(name, *operands, control=0):
    body = [word for operand_words in operands for word in operand_words]
    assert len(body) + 1 < 128
    return [OP[name] | control | ((len(body) + 1) << 24), *body]


def shader(stage, instructions):
    code = [word for instruction in instructions for word in instruction]
    return words((stage << 16) | 0x50, len(code) + 2, *code)


def compute_program():
    ds = lambda k, i, m="x": operand(k, i, mask=m)
    ss = lambda k, i, c="x": operand(k, i, scalar=c)
    tid, lid = operand("tid", scalar="x"), operand("lid", scalar="x")
    return [
        inst("dcl_global_flags"),
        inst("dcl_constant_buffer", operand("cb", 0, 1, mask="xyzw")),
        inst("dcl_resource_structured", operand("t", 0, mask="xyzw"), [4]),
        inst("dcl_uav_raw", operand("u", 0, mask="xyzw")),
        inst("dcl_tgsm_raw", operand("g", 0, mask="xyzw"), [4]),
        inst("dcl_input", operand("tid", mask="xyz")),
        inst("dcl_input", operand("lid", mask="xyz")),
        inst("dcl_thread_group", [4, 1, 1]),
        inst("dcl_temps", [6]),
        # DirectX shared memory is uninitialized. Lane zero initializes g0.
        inst("ieq", ds("r", 2), lid, imm(0)),
        inst("if", ss("r", 2), control=NZ),
        inst("store_raw", ds("g", 0), imm(0), imm(0)),
        inst("endif"),
        inst("sync", control=0x1800),
        inst("ld_structured", ds("r", 0), tid, imm(0), operand("t", 0, scalar="x")),
        inst("iadd", ds("r", 0), ss("r", 0), operand("cb", 0, 0, scalar="x")),
        inst("mov", ds("r", 1), imm(0)),
        inst("loop"),
        inst("iadd", ds("r", 0), ss("r", 0), imm(1)),
        inst("iadd", ds("r", 1), ss("r", 1), imm(1)),
        inst("ige", ds("r", 2), ss("r", 1), imm(2)),
        inst("breakc", ss("r", 2), control=NZ),
        inst("endloop"),
        inst("and", ds("r", 2), tid, imm(1)),
        inst("if", ss("r", 2), control=NZ),
        inst("iadd", ds("r", 0), ss("r", 0), imm(2)),
        inst("endif"),
        inst("atomic_iadd", ds("g", 0), imm(0), ss("r", 0)),
        inst("sync", control=0x1800),
        inst("ld_raw", ds("r", 3), imm(0), operand("g", 0, scalar="x")),
        inst("ishl", ds("r", 4), tid, imm(2)),
        inst("iadd", ds("r", 5), ss("r", 0), ss("r", 3)),
        inst("store_raw", ds("u", 0), ss("r", 4), ss("r", 5)),
        inst("ret"),
    ]


def vertex_program():
    return [
        inst("dcl_global_flags"),
        inst("dcl_constant_buffer", operand("cb", 0, 2, mask="xyzw")),
        inst("dcl_input", operand("v", 0, mask="xyzw")),
        inst("dcl_output_siv", operand("o", 0, mask="xyzw"), [1]),
        inst("dcl_output", operand("o", 1, mask="xyzw")),
        inst("mov", operand("o", 0, mask="xyzw"), operand("v", 0)),
        inst("mad", operand("o", 1, mask="xyzw"), operand("v", 0),
             operand("cb", 0, 0), operand("cb", 0, 1)),
        inst("ret"),
    ]


def pixel_solid_program():
    out = operand("o", 0, mask="xyzw")
    temp = operand("r", 0, mask="xyzw")
    def put(component, value):
        return inst("mov", operand("r", 0, mask=component), imm_float(value))
    return [
        inst("dcl_global_flags"),
        inst("dcl_output", out),
        inst("dcl_temps", [1]),
        put("x", 1.0),
        put("y", 0.0),
        put("z", 0.0),
        put("w", 1.0),
        inst("mov", out, temp),
        inst("ret"),
    ]


def pixel_program():
    return [
        inst("dcl_global_flags"),
        inst("dcl_resource", operand("t", 0, mask="xyzw"), [0x5555], control=3 << 11),
        inst("dcl_sampler", operand("s", 0, none=True)),
        inst("dcl_input_ps", operand("v", 0, mask="xyzw"), control=2 << 11),
        inst("dcl_output", operand("o", 0, mask="xyzw")),
        inst("dcl_temps", [2]),
        inst("sample", operand("r", 0, mask="xyzw"), operand("v", 0),
             operand("t", 0), operand("s", 0, none=True)),
        inst("lt", operand("r", 1, mask="x"), operand("v", 0, scalar="x"), imm_float(0.5)),
        inst("discard", operand("r", 1, scalar="x"), control=NZ),
        inst("mov", operand("o", 0, mask="xyzw"), operand("r", 0)),
        inst("ret"),
    ]


# Reflection records use the documented SM5 Win32 reflection field meanings
# and the RDEF and signature record layout (offsets relative to chunk data).
def reflection(target, buffers, resources):
    header = 60
    cb_offset = header
    resource_offset = cb_offset + 24 * len(buffers)
    out = bytearray(resource_offset + 32 * len(resources))

    def string(text):
        pos = len(out)
        out.extend(text.encode("ascii") + b"\0")
        return pos

    def align():
        out.extend(b"\0" * (-len(out) % 4))

    def put(offset, *values):
        out[offset:offset + 4 * len(values)] = words(*values)

    creator = string("Xenora original SM5 fixture assembler")
    put(0, len(buffers), cb_offset if buffers else 0, len(resources),
        resource_offset if resources else 0, target, 0, creator,
        int.from_bytes(b"RD11", "little"), 60, 24, 32, 40, 36, 12, 0)
    for bi, (name, byte_size, variables) in enumerate(buffers):
        buf_name = string(name)
        align()
        vars_offset = len(out)
        out.extend(bytes(40 * len(variables)))
        put(cb_offset + 24 * bi, buf_name, len(variables), vars_offset, byte_size, 0, 0)
        for vi, (var_name, offset, size, cls, ty, cols) in enumerate(variables):
            vname = string(var_name)
            typename = string("uint" if ty == 19 else "float4")
            align()
            type_offset = len(out)
            out.extend(struct.pack("<6H6I", cls, ty, 1, cols, 0, 0, 0, 0, 0, 0, 0, typename))
            put(vars_offset + 40 * vi, vname, offset, size, 0, type_offset, 0,
                MASK, 0, MASK, 0)
    for ri, (name, kind, ret, dim, samples, bind, count, flags) in enumerate(resources):
        name_offset = string(name)
        put(resource_offset + 32 * ri, name_offset, kind, ret, dim, samples, bind, count, flags)
    align()
    return bytes(out)


def signature(entries):
    out = bytearray(words(len(entries), 8) + bytes(24 * len(entries)))
    for i, (name, index, sysval, typ, register, mask, used) in enumerate(entries):
        pos = len(out)
        out.extend(name.encode("ascii") + b"\0")
        at = 8 + 24 * i
        out[at:at + 24] = struct.pack("<5IBBH", pos, index, sysval, typ, register, mask, used, 0)
    out.extend(bytes(-len(out) % 4))
    return bytes(out)


def statistics(instructions, temps):
    # SM5 STAT fixed DWORD counters. Non-applicable counters are zero.
    stats = [0] * 37
    stats[0] = sum((i[0] & 0x7ff) < 88 or (i[0] & 0x7ff) >= 163 for i in instructions)
    stats[1] = temps
    stats[3] = sum(88 <= (i[0] & 0x7ff) <= 162 for i in instructions)
    return words(*stats)


def root_signature():
    # Version 1 root descriptors b0, t0, u0, all-stage visibility.
    return words(1, 3, 24, 0, 84, 0, 2, 0, 60, 3, 0, 68, 4, 0, 76, 0, 0, 0, 0, 0, 0)


def md5_compress(state, block):
    values = struct.unpack("<16I", block)
    a, b, c, d = state
    for i in range(64):
        if i < 16:
            f, g, shift = (b & c) | (~b & d), i, (7, 12, 17, 22)[i % 4]
        elif i < 32:
            f, g, shift = (d & b) | (~d & c), (5*i + 1) % 16, (5, 9, 14, 20)[i % 4]
        elif i < 48:
            f, g, shift = b ^ c ^ d, (3*i + 5) % 16, (4, 11, 16, 23)[i % 4]
        else:
            f, g, shift = c ^ (b | ~d), (7*i) % 16, (6, 10, 15, 21)[i % 4]
        k = int(abs(math.sin(i + 1)) * (1 << 32))
        n = (a + f + k + values[g]) & MASK
        n = ((n << shift) | (n >> (32-shift))) & MASK
        a, b, c, d = d, (b + n) & MASK, b, c
    return tuple((old + new) & MASK for old, new in zip(state, (a, b, c, d)))


def checksum(message):
    state = (0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476)
    end = len(message) // 64 * 64
    for at in range(0, end, 64):
        state = md5_compress(state, message[at:at+64])
    tail = message[end:]
    if len(tail) >= 56:
        state = md5_compress(state, (tail + b"\x80").ljust(64, b"\0"))
        tail = b""
        final = words(len(message) * 8) + bytes(56) + words(len(message)*2 | 1)
    else:
        final = (words(len(message)*8) + tail + b"\x80").ljust(60, b"\0") + words(len(message)*2 | 1)
    return words(*md5_compress(state, final))


def container(chunks):
    offset = 32 + 4 * len(chunks)
    table, body = [], bytearray()
    for tag, data in chunks:
        assert len(tag) == 4 and len(data) % 4 == 0
        table.append(offset + len(body))
        body.extend(tag.encode("ascii") + words(len(data)) + data)
    data = bytearray(b"DXBC" + bytes(16) + words(1, offset + len(body), len(table), *table) + body)
    data[4:20] = checksum(data[20:])
    return bytes(data)


def fixtures():
    cs, vs, ps = compute_program(), vertex_program(), pixel_program()
    solid = pixel_solid_program()
    cb_cs = [("Constants", 16, [("Bias", 0, 4, 0, 19, 1)])]
    resources_cs = [("Constants", 0, 0, 0, 0, 0, 1, 0),
                    ("Words", 5, 6, 1, 4, 0, 1, 0),
                    ("Output", 8, 6, 1, 0, 0, 1, 0)]
    cb_vs = [("Transform", 32, [("Scale", 0, 16, 1, 3, 4), ("Offset", 16, 16, 1, 3, 4)])]
    resources_vs = [("Transform", 0, 0, 0, 0, 0, 1, 0)]
    resources_ps = [("Texture0", 2, 5, 4, 0, 0, 1, 0), ("Sampler0", 3, 0, 0, 0, 0, 1, 0)]
    position = ("POSITION", 0, 0, 3, 0, 15, 15)
    sv_position = ("SV_Position", 0, 1, 3, 0, 15, 0)
    vertex_uv = ("TEXCOORD", 0, 0, 3, 1, 15, 0)
    pixel_uv = ("TEXCOORD", 0, 0, 3, 0, 15, 15)
    pixel_out = ("SV_Target", 0, 64, 3, 0, 15, 0)
    return {
        "compute.dxbc": container([("RDEF", reflection(0x43530500, cb_cs, resources_cs)),
            ("ISGN", signature([])), ("OSGN", signature([])), ("SHEX", shader(5, cs)),
            ("STAT", statistics(cs, 6)), ("RTS0", root_signature()), ("SDBG", b"\0"*4)]),
        "vertex.dxbc": container([("RDEF", reflection(0xfffe0500, cb_vs, resources_vs)),
            ("ISGN", signature([position])), ("OSGN", signature([sv_position, vertex_uv])),
            ("SHEX", shader(1, vs)), ("STAT", statistics(vs, 0))]),
        "pixel.dxbc": container([("RDEF", reflection(0xffff0500, [], resources_ps)),
            ("ISGN", signature([pixel_uv])), ("OSGN", signature([pixel_out])),
            ("SHEX", shader(0, ps)), ("STAT", statistics(ps, 2))]),
        "pixel-solid.dxbc": container([("RDEF", reflection(0xffff0500, [], [])),
            ("ISGN", signature([])), ("OSGN", signature([pixel_out])),
            ("SHEX", shader(0, solid)), ("STAT", statistics(solid, 1))]),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for name, data in fixtures().items():
        path = HERE / name
        if args.check:
            if not path.is_file() or path.read_bytes() != data:
                raise SystemExit(f"{name}: differs from generator")
        else:
            path.write_bytes(data)
        print(f"{name}: {len(data)} bytes, checksum {data[4:20].hex()}")


if __name__ == "__main__":
    main()
