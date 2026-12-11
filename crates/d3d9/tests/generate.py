#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Assemble original, analytic SM3 fixtures using the public shader token layout."""
import argparse
import struct
from pathlib import Path

HERE = Path(__file__).resolve().parent


def register(kind, index):
    return 0x80000000 | ((kind & 7) << 28) | ((kind & 24) << 8) | index


def dst(kind, index, mask=15):
    return register(kind, index) | mask << 16


def src(kind, index, swizzle=0xE4, relative=False, modifier=0):
    return register(kind, index) | swizzle << 16 | int(relative) << 13 | modifier << 24


def ins(opcode, *params):
    return [opcode | len(params) << 24, *params]


def decl(usage, kind, index, usage_index=0):
    return ins(31, 0x80000000 | usage | usage_index << 16, dst(kind, index))


def floats(*values):
    return [struct.unpack('<I', struct.pack('<f', value))[0] for value in values]


def words(values):
    return struct.pack('<' + 'I' * len(values), *values)


def vertex():
    # a0.x = round(v0.x); output position c[a0.x].
    return words([
        0xFFFE0300,
        *decl(0, 1, 0),
        *decl(0, 6, 0),
        *ins(46, dst(3, 0, 1), src(1, 0, 0)),
        *ins(1, dst(6, 0), src(2, 0, relative=True), src(3, 0, 0)),
        0xFFFF,
    ])


def pixel():
    # r0 = 2*v0, oC0 = (ddx(v0) + ddy(v0)), oC1 = sample(s0,v0,LOD=v0.w).
    # Discard when any XYZ in v1 is negative.
    return words([
        0xFFFF0300,
        *decl(5, 1, 0),
        *decl(5, 1, 1, 1),
        *ins(31, 0x90000000, dst(10, 0)),
        *ins(48, dst(7, 0), 2, 0, 0, 0),
        *ins(81, dst(2, 0), *floats(0, 0, 0, 0)),
        *ins(1, dst(0, 0), src(2, 0)),
        *ins(38, src(7, 0, 0)),
        *ins(2, dst(0, 0), src(0, 0), src(1, 0)),
        *ins(39),
        *ins(91, dst(0, 1), src(0, 0)),
        *ins(92, dst(0, 2), src(0, 0)),
        *ins(2, dst(8, 0), src(0, 1), src(0, 2)),
        *ins(95, dst(0, 4), src(1, 0), src(10, 0)),
        *ins(1, dst(8, 1), src(0, 4)),
        *ins(1, dst(0, 3), src(1, 1)),
        *ins(65, dst(0, 3)),
        0xFFFF,
    ])


def constant_table():
    """Build a CTAB with numeric registers, nested structs and a sampler.

    Every byte offset is relative to the D3DXSHADER_CONSTANTTABLE start,
    following the CTAB FourCC. Structure layouts follow Microsoft Learn's
    D3DXSHADER_CONSTANTTABLE, CONSTANTINFO, TYPEINFO and STRUCTMEMBERINFO.
    """
    version = 0xFFFF0300
    table = bytearray(28 + 5 * 20)

    def append(data, alignment=1):
        table.extend(bytes((-len(table)) % alignment))
        offset = len(table)
        table.extend(data)
        return offset

    def string(value):
        return append(value.encode('ascii') + b'\0')

    def typ(cls, kind, rows, columns, count=1, members=()):
        member_offset = append(b''.join(struct.pack('<II', name, ty) for name, ty in members), 4) if members else 0
        return append(struct.pack('<6HI', cls, kind, rows, columns, count, len(members), member_offset), 4)

    creator, target = string('Xenora original assembler'), string('ps_3_0')
    scalar_float = typ(0, 3, 1, 1)
    vector_float = typ(1, 3, 1, 4)
    nested = typ(5, 0, 1, 1, members=[(string('strength'), scalar_float)])
    settings = typ(5, 0, 1, 5, members=[(string('tint'), vector_float), (string('nested'), nested)])
    boolean = typ(0, 1, 1, 1)
    integer = typ(1, 2, 1, 4)
    sampler = typ(4, 12, 1, 1)
    matrices = typ(3, 3, 3, 2, count=2)
    values = [
        (string('settings'), 2, 0, 2, settings, append(words(floats(1, 2, 3, 4, 5, 0, 0, 0)), 4)),
        (string('enabled'), 0, 0, 1, boolean, append(words([1]), 4)),
        (string('indices'), 1, 0, 1, integer, append(words([0xFFFFFFFE, 0, 17, 42]), 4)),
        (string('image'), 3, 0, 1, sampler, 0),
        (string('transforms'), 2, 2, 4, matrices, 0),
    ]
    struct.pack_into('<7I', table, 0, 28, creator, version, len(values), 28, 0, target)
    for i, (name, bank, index, count, ty, default) in enumerate(values):
        struct.pack_into('<I4HII', table, 28 + i * 20, name, bank, index, count, 0, ty, default)
    table.extend(bytes((-len(table)) % 4))
    payload = [0x42415443, *struct.unpack('<' + 'I' * (len(table) // 4), table)]
    return words([version, 0xFFFE | len(payload) << 16, *payload,
                  *ins(1, dst(8, 0), src(2, 0)), 0xFFFF])


def oracle():
    # Quad inputs: (0,0,0,1), (1/4,0,0,1), (0,1/2,0,1), (1/4,1/2,0,1).
    # r0 is doubled, so ddx(r0) = (1/2,0,0,0), ddy(r0) = (0,1,0,0).
    # The test sampler returns (u,v,LOD,1).
    result = []
    for u, v in ((0, 0), (0.25, 0), (0, 0.5), (0.25, 0.5)):
        result.extend((0.5, 1.0, 0.0, 0.0, u, v, 1.0, 1.0))
    return words(floats(*result))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    for name, data in (('relative.vs.bin', vertex()), ('quad.ps.bin', pixel()), ('quad.expected.bin', oracle()), ('ctab.ps.bin', constant_table())):
        path = HERE / name
        if args.check:
            if not path.exists() or path.read_bytes() != data:
                raise SystemExit(f'fixture differs: {path}')
        else:
            path.write_bytes(data)


if __name__ == '__main__':
    main()
