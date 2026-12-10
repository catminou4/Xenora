#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Generates fixture PDB files in the documented MSF 7.0 format, written from
the public Microsoft and LLVM format documentation. Two files are produced:
witness.pdb, a small valid database with symbols and line tables matching
the dbghelp-pdb guest witness, and mismatched.pdb, identical but for its
GUID. Usage: generate.py [--check]"""

import os
import struct
import sys

BLOCK = 512

# The fixture identity. The witness PE carries the same GUID and age in its
# RSDS CodeView entry; the generator of the PE reads them from fixture.ids.
GUID = bytes.fromhex("00112233445566778899aabbccddeeff")
ALT_GUID = bytes.fromhex("ffeeddccbbaa99887766554433221100")
AGE = 7
SIGNATURE = 0x5a17c0de

# The layout the witness module uses: one .text section of 0x200 bytes at
# RVA 0x1000. Section numbers are one-based.
TEXT_RVA = 0x1000
TEXT_SIZE = 0x200


def pad4(data):
    return data + b"\0" * ((4 - len(data) % 4) % 4)


def cstr(text):
    return text.encode("ascii") + b"\0"


def symbol_record(kind, payload):
    body = struct.pack("<H", kind) + payload
    return struct.pack("<H", len(body)) + body


def s_lproc32(name, section, offset, code_len):
    payload = (
        b"\0" * 12  # parent, end, next
        + struct.pack("<I", code_len)
        + b"\0" * 8  # dbg start, dbg end
        + struct.pack("<I", 0)  # type index
        + struct.pack("<i", offset)
        + struct.pack("<H", section)
        + b"\0"  # flags
        + cstr(name)
    )
    return symbol_record(0x110F, payload)


def s_gproc32(name, section, offset, code_len):
    payload = (
        b"\0" * 12
        + struct.pack("<I", code_len)
        + b"\0" * 8
        + struct.pack("<I", 0)
        + struct.pack("<i", offset)
        + struct.pack("<H", section)
        + b"\0"
        + cstr(name)
    )
    return symbol_record(0x1110, payload)


def s_pub32(name, section, offset):
    payload = struct.pack("<I", 0) + struct.pack("<i", offset) + struct.pack("<H", section) + cstr(name)
    return symbol_record(0x110E, payload)


def s_gdata32(name, section, offset):
    payload = struct.pack("<I", 0) + struct.pack("<i", offset) + struct.pack("<H", section) + cstr(name)
    return symbol_record(0x110D, payload)


DEFAULT_LAYOUT = {
    "hidden_offset": 0x40,
    "hidden_length": 0x30,
    "exported_offset": 0x80,
    "exported_length": 0x20,
    "section_count": 1,
    "text_rva": TEXT_RVA,
    "text_size": TEXT_SIZE,
}


def build_module_stream(layout=DEFAULT_LAYOUT):
    """One module stream: signature, symbols, then C13 subsections."""
    hidden_at = layout["hidden_offset"]
    hidden_len = layout["hidden_length"]
    exported_at = layout["exported_offset"]
    exported_len = layout["exported_length"]
    symbols = (
        s_lproc32("hidden_helper", 1, hidden_at, hidden_len)
        + s_gproc32("exported_entry", 1, exported_at, exported_len)
        + s_pub32("public_anchor", 1, 0x10)
        + s_gdata32("global_counter", 1, 0x120)
    )
    # C13: DEBUG_S_LINES (0xF2) then DEBUG_S_FILECHKSMS (0xF4).
    # The lines subsection covers code at section offset 0x40, size 0x60.
    # Line number entries are relative offsets within that contribution.
    # main.c lines: 0x40->40 (0x10 bytes), 0x50->41, 0x60->42, 0x70->44,
    # then exported_entry: 0x80->50 (0x10), 0x90->51, 0xa0->52.
    def line_entry(offset, line, col):
        packed = (line & 0xFFFFFF) | (1 << 31)  # statement bit
        entry = struct.pack("<II", offset, packed)
        entry += struct.pack("<HH", col, col + 8)
        return entry

    # The contribution covers both functions; line numbers are the
    # documented synthetic values of the fixture.
    span_start = min(hidden_at, exported_at)
    span_end = max(hidden_at + hidden_len, exported_at + exported_len)
    h_quarter = max(1, hidden_len // 4)
    e_quarter = max(1, exported_len // 4)
    entries = []
    for step in range(4):
        entries.append(line_entry(hidden_at - span_start + step * h_quarter, 40 + step, 5 + (step % 2) * 4))
    for step in range(3):
        entries.append(line_entry(exported_at - span_start + step * e_quarter, 50 + step, 5 + (step % 2) * 4))
    entries.sort(key=lambda entry: struct.unpack("<I", entry[:4])[0])
    lines_lines = b"".join(entries)
    file_block = struct.pack("<III", 0, len(entries), 12 + len(lines_lines)) + lines_lines
    lines_payload = (
        struct.pack("<iHHI", span_start, 1, 1, span_end - span_start)
        + file_block
    )
    lines_subsection = struct.pack("<II", 0xF2, len(lines_payload)) + lines_payload

    # Checksum entries: one per file, name offset into the names buffer.
    # Entry zero sits at payload offset zero, which the file block references.
    checksum_entry = struct.pack("<IBB", 0, 16, 0) + b"\xaa" * 16  # md5-ish filler
    checksums_payload = pad4(checksum_entry)
    checksums_subsection = struct.pack("<II", 0xF4, len(checksums_payload)) + checksums_payload

    c13 = pad4(lines_subsection) + pad4(checksums_subsection)
    return struct.pack("<I", 4) + symbols + c13, len(symbols), len(c13)


def build_dbi(mod_stream_index, section_stream_index, sym_bytes, c13_bytes, layout=DEFAULT_LAYOUT):
    header = struct.pack(
        "<iIIHHHHHHiiiiiIiiHHI",
        -1,  # version signature
        20000215,  # version
        AGE,
        2,  # global stream index
        0,  # build number
        2,  # public stream index
        0,  # pdb dll version
        mod_stream_index,  # sym record stream (unused per-module)
        0,  # pdb dll rbld
        0,  # mod info size (patched below)
        0,  # section contribution size
        0,  # section map size
        0,  # source info size
        0,  # type server size
        0,  # mfc type server index
        11 * 2,  # optional dbg header size (11 entries)
        0,  # ec size
        0,  # flags
        0x8664,  # machine
        0,  # padding
    )
    # One module info entry: fixed 64 bytes then two aligned cstrings.
    contrib = struct.pack("<HhiiIHHII", 1, 0, layout["hidden_offset"], 0x60, 0x60000020, 0, 0, 0, 0)
    fixed = (
        struct.pack("<I", 0)  # unused1
        + contrib
        + struct.pack("<H", 0)  # flags
        + struct.pack("<H", mod_stream_index)
        + struct.pack("<I", sym_bytes)
        + struct.pack("<I", 0)  # c11 bytes
        + struct.pack("<I", c13_bytes)
        + struct.pack("<H", 1)  # source file count
        + b"\0\0"
        + struct.pack("<I", 0)  # unused2
        + struct.pack("<I", 0)  # source file name index
        + struct.pack("<I", 0)  # pdb file path name index
    )
    assert len(fixed) == 64
    entry = fixed + cstr("witness.obj") + cstr("witness.obj")
    entry = pad4(entry)
    mod_info = entry
    header = header[:24] + struct.pack("<i", len(mod_info)) + header[28:]
    # Optional debug header: 11 u16 stream indexes, section headers at slot 5.
    optional = struct.pack("<11H", 0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF, section_stream_index,
                           0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF, 0xFFFF)
    return header + mod_info + optional


def build_pdb_stream(guid):
    # The names buffer carries one file name at offset zero.
    names_buffer = cstr("main.c")
    # Named stream map: buffer length, buffer, then hash header with one
    # entry ("/names" itself is conventional but unused here).
    entries = 1
    capacity = 32
    present_words = 1
    bitset = struct.pack("<I", 1)
    hash_part = struct.pack(
        "<III", entries, capacity, present_words
    ) + bitset + struct.pack("<I", 0) + struct.pack("<II", 0, 0xFFFF)
    body = (
        struct.pack("<III", 20000404, SIGNATURE, AGE)
        + guid
        + struct.pack("<I", len(names_buffer))
        + names_buffer
        + hash_part
    )
    return body


def build_section_stream(layout=DEFAULT_LAYOUT):
    # IMAGE_SECTION_HEADER rows in the documented layout, one per section.
    out = b""
    for row in layout.get("sections", [(TEXT_SIZE, TEXT_RVA, TEXT_SIZE)]):
        vsize, rva, raw = row
        out += b".text\0\0\0" + struct.pack("<IIIIIIHHI", vsize, rva, raw, 0x200, 0, 0, 0, 0, 0x60000020)
    return out


def assemble(streams):
    """Packs streams into an MSF 7.0 file with 512-byte blocks."""
    # Layout: block 0 = superblock, then stream blocks, then the directory,
    # then the block map. The directory content is known only after stream
    # placement, so iterate once: compute sizes, place, then emit.
    pieces = []
    block_lists = []
    next_block = 1
    for data in streams:
        present = data is not None and len(data) > 0
        if present:
            count = (len(data) + BLOCK - 1) // BLOCK
            blocks = list(range(next_block, next_block + count))
            pieces.append((next_block, data))
            block_lists.append(blocks)
            next_block += count
        else:
            block_lists.append(None)
    # The directory: count, sizes, then block numbers.
    directory = struct.pack("<I", len(streams))
    for index, data in enumerate(streams):
        present = data is not None and len(data) > 0
        directory += struct.pack("<I", len(data) if present else 0xFFFFFFFF)
    for blocks in block_lists:
        if blocks is not None:
            for number in blocks:
                directory += struct.pack("<I", number)
    directory_blocks = list(range(next_block, next_block + (len(directory) + BLOCK - 1) // BLOCK))
    pieces.append((next_block, directory))
    next_block += len(directory_blocks)
    block_map_block = next_block
    next_block += 1
    # The block map: one block listing the directory block numbers.
    block_map = b"".join(struct.pack("<I", n) for n in directory_blocks)

    total_blocks = next_block
    image = bytearray(total_blocks * BLOCK)

    def put(block, data):
        start = block * BLOCK
        image[start:start + len(data)] = data

    superblock = (
        b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\0\0\0"
        + struct.pack("<I", BLOCK)  # block size
        + struct.pack("<I", 1)  # free block map block
        + struct.pack("<I", total_blocks)
        + struct.pack("<I", len(directory))
        + struct.pack("<I", 0)
        + struct.pack("<I", block_map_block)
    )
    put(0, superblock)
    for block, data in pieces:
        put(block, data)
    put(block_map_block, block_map)
    return bytes(image)


def build(guid, layout=DEFAULT_LAYOUT):
    module_stream, sym_bytes, c13_bytes = build_module_stream(layout)
    streams = [
        b"",  # stream 0: the legacy directory, empty
        build_pdb_stream(guid),
        b"",  # stream 2: TPI, unused
        b"",  # stream 3: DBI placeholder index fixed below
        b"",  # stream 4: IPI, unused
        module_stream,  # stream 5
        build_section_stream(layout),  # stream 6
    ]
    streams[3] = build_dbi(5, 6, sym_bytes, c13_bytes, layout)
    return assemble(streams)


def content():
    return build(GUID), build(ALT_GUID)


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    valid, mismatched = content()
    if "--check" in sys.argv:
        for name, data in [("witness.pdb", valid), ("mismatched.pdb", mismatched)]:
            target = os.path.join(here, name)
            with open(target, "rb") as handle:
                if handle.read() != data:
                    print(f"{name} is not reproducible", file=sys.stderr)
                    sys.exit(1)
        print("pdb fixtures are reproducible")
        return
    for name, data in [("witness.pdb", valid), ("mismatched.pdb", mismatched)]:
        with open(os.path.join(here, name), "wb") as handle:
            handle.write(data)
        print(f"{name} written ({len(data)} bytes)")


if __name__ == "__main__":
    main()
