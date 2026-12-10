#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent, fixed-layout serialization oracle for the test object.

Based on C706 chapter 14 and MS-RPCE 2.2.5-2.2.7. The referent
identifiers are arbitrary nonzero identifiers chosen by Xenora's writer.
"""
import struct
import sys
import uuid


def object_bytes(width, endian):
    buf = bytearray()

    def append(size, value):
        buf.extend(bytes(-len(buf) % size))
        fmt = {1: "B", 2: "H", 4: "I", 8: "Q"}[size]
        buf.extend(struct.pack(endian + fmt, value))

    # Conformance precedes the fixed structure body. The object contains
    # a discriminant, two aliased full pointers, a unique pointer, a NULL
    # unique pointer, a non-encapsulated union and a terminal array.
    append(width, 3)
    if width == 8:
        buf.extend(bytes(-len(buf) % 8))
    append(4, 7)
    # C706 14.3.11.1: the one distinct full referent uses identifier 1.
    append(width, 1)
    append(width, 1)
    append(width, 0x20000)
    append(width, 0)
    append(4, 7)
    append(2, 0x3344)
    # NDR64 structure fixed portion is padded to its declared alignment
    # before conformant (or varying) tail data, MS-RPCE 2.2.5.3.4.
    if width == 8:
        buf.extend(bytes(-len(buf) % 8))
    for value in (0x11, 0x22, 0x33):
        append(1, value)
    # First full referent, a unique-pointer referent (whose body
    # contains another pointer), and the nested pointee.
    append(4, 0x12345678)
    append(width, 0x20000 + width)
    append(width, 4)
    append(width, 0)
    append(width, 4)
    for unit in (ord("N"), ord("D"), ord("R"), 0):
        append(2, unit)
    return bytes(buf)


def pickle(width, endian, data):
    if width == 4:
        alignment = 8
        header = bytes([1, 0x10 if endian == "<" else 0, 8, 0]) + bytes([0xCC]) * 4
        filler = bytes(4)
    else:
        alignment = 16
        header = (
            bytes([2, 0x10, 64, 0])
            + bytes([0xCC]) * 20
            + uuid.UUID("71710533-beba-4937-8319-b5dbef9ccc36").bytes_le
            + struct.pack("<I", 1)
            + bytes(20)
        )
        filler = bytes(12)
    payload = data + bytes(-len(data) % alignment)
    return header + struct.pack(endian + "I", len(payload)) + filler + payload


def trailing_gap_vectors():
    # MS-RPCE 4.8: a long and short require two additional wire octets.
    # Python independently declares the pad bytes as part of the layout.
    fixed = struct.pack("<IH2x", 0x11223344, 0x5566)
    second = struct.pack("<IH2x", 0x99AABBCC, 0x7788)
    yield fixed
    yield fixed + second
    # The fixed prefix is padded before the conformant/varying data.
    yield struct.pack("<QIH2x3B", 3, 0x11223344, 0x5566, 1, 2, 3)
    yield struct.pack("<IH2xQQ3B", 0x11223344, 0x5566, 1, 3, 1, 2, 3)
    yield struct.pack("<QIH2xQQ3B", 5, 0x11223344, 0x5566, 1, 3, 1, 2, 3)


def procedure_vector(width, header_order, body_order):
    # DCE ES v1 procedure envelope, Apple dcerpc public source commit
    # bd29d09d098b8076d6653c877ca44cda3702d58f: idlddefs.h and pickling.c.
    # NDR64 in this envelope is Xenora's explicitly local extension.
    syntax_uuid = uuid.UUID(
        "8a885d04-1ceb-11c9-9fe8-08002b104860"
        if width == 4 else "71710533-beba-4937-8319-b5dbef9ccc36"
    )
    interface_uuid = uuid.UUID("12345678-abcd-ef01-2345-6789abcdef01")
    to_wire_uuid = lambda identifier: (
        identifier.bytes_le if header_order == "<" else identifier.bytes
    )
    syntax_version = 2 if width == 4 else 1
    header = (
        bytes([1, int(header_order == "<"), 0, 0])
        + to_wire_uuid(syntax_uuid)
        + struct.pack(header_order + "I", syntax_version)
        + to_wire_uuid(interface_uuid)
        + struct.pack(header_order + "HHI", 3, 7, 13)
        + bytes([int(body_order == "<"), 0, 0, 0])
        + bytes(4)
    )
    assert len(header) == 56
    # Byte, hyper (naturally aligned to 8), top-level unique pointer to
    # ULONG and final byte. The pointer marker is arbitrary and nonzero.
    body = struct.pack(
        body_order + "B7xQ" + ("I" if width == 4 else "Q") + "IB",
        0x7E, 0x1122334455667788, 0x20000, 0xDEADBEEF, 0x99
    )
    return header + body + bytes(-len(body) % 8)


if __name__ == "__main__":
    if sys.argv[1:] == ["--procedure"]:
        for width, header_order, body_order in (
            (4, "<", "<"), (4, ">", ">"), (8, "<", "<"), (4, ">", "<")
        ):
            print(procedure_vector(width, header_order, body_order).hex())
        sys.exit(0)
    if sys.argv[1:] == ["--trailing-gap"]:
        for vector in trailing_gap_vectors():
            print(vector.hex())
        sys.exit(0)
    if sys.argv[1:] == ["--expression-count"]:
        count = (3 * 2) - 1
        for width, fmt in ((4, "I"), (8, "Q")):
            wire = struct.pack("<" + fmt + "I" * count, count, *range(1, count + 1))
            print(wire.hex())
            print(pickle(width, "<", wire).hex())
        sys.exit(0)
    for width, endian in ((4, "<"), (4, ">"), (8, "<")):
        wire = object_bytes(width, endian)
        print(wire.hex())
        print(pickle(width, endian, wire).hex())
