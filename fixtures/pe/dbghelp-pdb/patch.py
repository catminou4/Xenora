#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Post-link patcher of the dbghelp-pdb witness. Generates the database pair
matching the final layout of the executable, writes both databases into the
embedded blobs and activates the RSDS debug directory.

Usage: patch.py EXE OUT_DIR — reads the map file next to the executable."""

import os
import struct
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "pdb"))
import generate as pdbgen

SENTINEL_DBG = b"XENDBG01"
SENTINEL_PDB = b"XENPDBLOB1"
SENTINEL_ALT = b"XENPDBLOB2"


def u16(data, at):
    return struct.unpack("<H", data[at:at + 2])[0]


def u32(data, at):
    return struct.unpack("<I", data[at:at + 4])[0]


def main():
    exe_path, out_dir = sys.argv[1], sys.argv[2]
    image = bytearray(open(exe_path, "rb").read())

    pe = u32(image, 0x3C)
    section_count = u16(image, pe + 6)
    optional = pe + 24
    magic = u16(image, optional)
    if magic != 0x20B:
        print("not a PE32+ image", file=sys.stderr)
        sys.exit(1)
    section_table = optional + u16(image, pe + 20)

    sections = []
    for index in range(section_count):
        at = section_table + index * 40
        name = bytes(image[at:at + 8]).rstrip(b"\0").decode("ascii", "replace")
        vsize, vaddr, rawsize, rawptr = struct.unpack("<IIII", image[at + 8:at + 24])
        sections.append({"name": name, "vaddr": vaddr, "vsize": vsize, "rawptr": rawptr, "rawsize": rawsize, "index": index + 1})

    def file_to_rva(offset):
        for section in sections:
            if section["rawptr"] <= offset < section["rawptr"] + section["rawsize"]:
                return section["vaddr"] + (offset - section["rawptr"]), section
        return None, None

    # The map file names the functions by segment:offset and flat address.
    map_path = exe_path + ".map"
    functions = {}
    text_addresses = []
    for line in open(map_path):
        parts = line.split()
        if len(parts) >= 3 and ":" in parts[0]:
            segoff = parts[0].split(":")
            if len(segoff) != 2:
                continue
            try:
                segment = int(segoff[0], 16)
                int(segoff[1], 16)
                address = int(parts[2], 16)
            except ValueError:
                continue
            name = parts[1]
            if segment == 1 and not name.startswith("??"):
                text_addresses.append(address)
            for wanted, mangled in (("hidden_helper", "?hidden_helper@@YAHH@Z"), ("exported_entry", "?exported_entry@@YAHH@Z")):
                if name == mangled or name == wanted:
                    functions[wanted] = (segment, address)
    if "hidden_helper" not in functions or "exported_entry" not in functions:
        print(f"required symbols missing from the map: {sorted(functions)}", file=sys.stderr)
        sys.exit(1)

    image_base = u32(image, optional + 28) | (u32(image, optional + 24 + 4) << 32) if False else struct.unpack("<Q", image[optional + 24:optional + 32])[0]

    # The executable layout: hidden_helper and exported_entry in .text.
    text = next((s for s in sections if s["name"] == ".text"), sections[0])
    def section_offset(name):
        segment, address = functions[name]
        rva = address - image_base
        return rva - text["vaddr"]
    hidden_off = section_offset("hidden_helper")
    exported_off = section_offset("exported_entry")
    if not (0 < hidden_off < text["vsize"]) or not (0 < exported_off < text["vsize"]):
        print("function offsets outside .text", file=sys.stderr)
        sys.exit(1)

    # Generate the matched databases: section one is .text here because lld
    # orders it first in every fixture the campaign builds.
    layout = dict(pdbgen.DEFAULT_LAYOUT)
    layout["hidden_offset"] = hidden_off
    layout["exported_offset"] = exported_off
    # Each function's length reaches the next text symbol: the line table
    # then covers the whole body, never a byte beyond it.
    def length_of(name):
        segment, address = functions[name]
        later = [other for other in sorted(text_addresses) if other > address]
        span = (later[0] - address) if later else 0x10
        return max(8, min(span, 0x100))
    layout["hidden_length"] = length_of("hidden_helper")
    layout["exported_length"] = length_of("exported_entry")
    layout["sections"] = [(s["vsize"], s["vaddr"], s["rawsize"]) for s in sections]
    valid = pdbgen.build(pdbgen.GUID, layout)
    mismatched = pdbgen.build(pdbgen.ALT_GUID, layout)

    # Write both blobs in place over their sentinels.
    def plant(sentinel, payload, capacity):
        at = image.find(sentinel)
        if at < 0:
            print(f"blob sentinel {sentinel!r} missing", file=sys.stderr)
            sys.exit(1)
        if len(payload) > capacity - 16:
            print("pdb larger than its blob", file=sys.stderr)
            sys.exit(1)
        start = at + 16
        struct.pack_into("<I", image, at + 12, len(payload))
        image[start:start + len(payload)] = payload
        return at

    plant(SENTINEL_PDB, valid, 8192)
    plant(SENTINEL_ALT, mismatched, 8192)

    # Activate the debug directory: the staging area holds the entry at
    # sentinel+8 and the RSDS payload 28 bytes later.
    dbg_at = image.find(SENTINEL_DBG)
    if dbg_at < 0:
        print("debug sentinel missing", file=sys.stderr)
        sys.exit(1)
    entry_file = dbg_at + 8
    rsds_file = dbg_at + 8 + 28
    entry_rva, _section = file_to_rva(entry_file)
    rsds_rva, _ = file_to_rva(rsds_file)
    if entry_rva is None or rsds_rva is None:
        print("debug area outside any section", file=sys.stderr)
        sys.exit(1)
    pdb_name = b"witness.pdb\0"
    rsds_size = 24 + len(pdb_name)
    struct.pack_into("<IIHHIIII", image, entry_file,
                     0, 0x60000001, 0, 0, 2, rsds_size, rsds_rva, rsds_file)
    # The optional header data directory, slot six.
    directory_slot = optional + 96 + 6 * 8
    struct.pack_into("<II", image, directory_slot, entry_rva, 28)

    open(exe_path, "wb").write(bytes(image))
    with open(os.path.join(out_dir, "witness.pdb"), "wb") as out:
        out.write(valid)
    print(f"patched: hidden at .text+{hidden_off:#x}, exported at .text+{exported_off:#x}, pdb {len(valid)} bytes")


if __name__ == "__main__":
    main()
