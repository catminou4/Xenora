#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later

"""Independent encoder and decoder for the ui-controls binary fixtures.

This script is deliberately a second implementation, written from the public
Microsoft structures, and shares no code with the Rust crate:

  * DLGTEMPLATE / DLGTEMPLATEEX and DLGITEMTEMPLATE / DLGITEMTEMPLATEEX
    https://learn.microsoft.com/en-us/windows/win32/dlgbox/dlgtemplateex
    https://learn.microsoft.com/en-us/windows/win32/dlgbox/dlgitemtemplateex
  * MENUHEADER / MENUITEMTEMPLATE and MENUEX_TEMPLATE_HEADER / ITEM
    https://learn.microsoft.com/en-us/windows/win32/menurc/menuex-template-header
  * ACCEL
    https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-accel

`--write` rebuilds crates/ui-controls/tests/fixtures and prints the decoded
fields as JSON. `--check` rebuilds in memory and fails when a committed
fixture differs. The fixtures are synthetic. Agreement between this decoder
and the Rust crate is cross-language synthetic evidence; it is not Windows
execution and not independent acceptance.
"""

import argparse
import json
import struct
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "crates" / "ui-controls" / "tests" / "fixtures"

DS_SETFONT = 0x0040
DS_MODALFRAME = 0x0080
MF_POPUP = 0x0010
MEX_POPUP = 0x0001
MF_END = 0x0080
MF_SEPARATOR = 0x0800
MF_GRAYED = 0x0001
MF_CHECKED = 0x0008
MFS_CHECKED = 0x0008
MFS_GRAYED = 0x0003
FVIRTKEY = 0x01
FSHIFT = 0x04
FCONTROL = 0x08
FALT = 0x10


def utf16(text):
    return text.encode("utf-16-le") + b"\x00\x00"


def align4(data):
    while len(data) % 4:
        data.append(0)
    return data


def sz_or_ord(value):
    if value is None:
        return b"\x00\x00"
    if isinstance(value, int):
        return b"\xff\xff" + struct.pack("<H", value)
    return utf16(value)


def build_dialog_ex():
    out = bytearray()
    out += struct.pack("<HH", 1, 0xFFFF)
    out += struct.pack("<I", 0x0042)  # helpID
    out += struct.pack("<I", 0)  # exStyle
    out += struct.pack("<I", DS_SETFONT | DS_MODALFRAME | 0x00C80000)  # style
    out += struct.pack("<H", 2)  # cDlgItems
    out += struct.pack("<hhhh", 0, 0, 240, 120)
    out += sz_or_ord(5)  # menu ordinal
    out += sz_or_ord(None)  # dialog class
    out += utf16("Fixture")
    out += struct.pack("<HHBB", 9, 400, 1, 0)
    out += utf16("MS Shell Dlg")
    align4(out)

    def item(style, rect, item_id, cls, title, extra=b""):
        block = bytearray()
        block += struct.pack("<III", 0, 0, style)  # helpID, exStyle, style
        block += struct.pack("<hhhh", *rect)
        block += struct.pack("<I", item_id)
        block += sz_or_ord(cls)
        block += sz_or_ord(title)
        block += struct.pack("<H", len(extra))
        block += extra
        return block

    out += item(0x50010000, (10, 10, 60, 14), 1001, 0x0080, "OK")
    align4(out)
    out += item(0x50000000, (10, 30, 100, 12), 1002, 0x0081, "", b"\x01\x02\x03")
    align4(out)
    return bytes(out)


def build_dialog_classic():
    out = bytearray()
    out += struct.pack("<II", DS_SETFONT | 0x00C80000, 0)
    out += struct.pack("<H", 1)
    out += struct.pack("<hhhh", 1, 2, 180, 90)
    out += sz_or_ord(None)
    out += sz_or_ord(None)
    out += utf16("Old")
    out += struct.pack("<H", 8)
    out += utf16("")
    align4(out)
    out += struct.pack("<II", 0x50010000, 0)
    out += struct.pack("<hhhh", 0, 0, 10, 10)
    out += struct.pack("<H", 7)
    out += sz_or_ord(0x0082)
    out += sz_or_ord(None)
    out += struct.pack("<H", 0)
    return bytes(out)


def build_menu_classic():
    out = bytearray()
    out += struct.pack("<HH", 0, 0)
    out += struct.pack("<H", MF_POPUP)
    out += utf16("&File")
    out += struct.pack("<H", 0)
    out += struct.pack("<H", 100)
    out += utf16("&New")
    out += struct.pack("<H", MF_GRAYED | MF_END)
    out += struct.pack("<H", 101)
    out += utf16("E&xit")
    out += struct.pack("<H", MF_END)
    out += struct.pack("<H", 900)
    out += utf16("&Help")
    return bytes(out)


def build_menu_ex():
    out = bytearray()
    out += struct.pack("<HHI", 1, 4, 0)

    def item(item_type, state, item_id, flags, text):
        out.extend(struct.pack("<IIIH", item_type, state, item_id, flags))
        out.extend(utf16(text))
        # Microsoft requires every MENUEX item on a DWORD boundary.
        while len(out) % 4:
            out.append(0)

    # wFlags bit 0 marks a popup in MENUEX; the classic MF_POPUP is not used.
    item(0, 0, 0, MEX_POPUP, "&View")
    item(0, MFS_CHECKED, 200, MF_END, "&Grid")
    item(0, 0, 300, MF_END, "About")
    return bytes(out)


def build_accel():
    records = [
        (FVIRTKEY | FCONTROL, 0x41, 40001),
        (0, 0x42, 40002),
        (FVIRTKEY | FSHIFT | FALT, 0x70, 40003),
    ]
    out = bytearray()
    for flags, key, command in records:
        out += struct.pack("<BxHH", flags, key, command)
    return bytes(out)


def decode_dialog(data):
    offset = 0

    def u16():
        nonlocal offset
        value = struct.unpack_from("<H", data, offset)[0]
        offset += 2
        return value

    def i16():
        nonlocal offset
        value = struct.unpack_from("<h", data, offset)[0]
        offset += 2
        return value

    def u32():
        nonlocal offset
        value = struct.unpack_from("<I", data, offset)[0]
        offset += 4
        return value

    def string():
        nonlocal offset
        start = offset
        while struct.unpack_from("<H", data, offset)[0] != 0:
            offset += 2
            if offset - start > 8192:
                raise ValueError("unterminated string")
        offset += 2
        return data[start:offset - 2].decode("utf-16-le")

    def reference():
        nonlocal offset
        first = struct.unpack_from("<H", data, offset)[0]
        if first == 0:
            offset += 2
            return {"kind": "none"}
        if first == 0xFFFF:
            offset += 2
            return {"kind": "ordinal", "value": u16()}
        return {"kind": "name", "value": string()}

    def align():
        nonlocal offset
        offset += (-offset) % 4

    extended = struct.unpack_from("<H", data, 0)[0] == 1
    result = {"extended": extended}
    if extended:
        version = u16()
        signature = u16()
        assert version == 1 and signature == 0xFFFF
        result["help_id"] = u32()
        result["extended_style"] = u32()
        style = u32()
        count = u16()
        rect = [i16() for _ in range(4)]
        result["menu"] = reference()
        result["class"] = reference()
        result["title"] = string()
        if style & DS_SETFONT:
            result["font"] = {
                "point_size": u16(),
                "weight": u16(),
                "italic": bool(data[offset]),
                "charset": data[offset + 1],
                "typeface": None,
            }
            offset += 2
            result["font"]["typeface"] = string()
        else:
            result["font"] = None
    else:
        style = u32()
        result["extended_style"] = u32()
        count = u16()
        rect = [i16() for _ in range(4)]
        result["help_id"] = 0
        result["menu"] = reference()
        result["class"] = reference()
        result["title"] = string()
        if style & DS_SETFONT:
            result["font"] = {
                "point_size": u16(),
                "weight": 0,
                "italic": False,
                "charset": 0,
                "typeface": string(),
            }
        else:
            result["font"] = None
    result["style"] = style
    result["rect"] = rect
    items = []
    for _ in range(count):
        align()
        item = {}
        if extended:
            item["help_id"] = u32()
            item["extended_style"] = u32()
            item["style"] = u32()
        else:
            item["style"] = u32()
            item["extended_style"] = u32()
            item["help_id"] = 0
        item["rect"] = [i16() for _ in range(4)]
        item["id"] = u32() if extended else u16()
        item["class"] = reference()
        item["title"] = reference()
        extra = u16()
        item["creation_data"] = list(data[offset:offset + extra])
        offset += extra
        items.append(item)
    result["items"] = items
    result["parsed_bytes"] = offset
    return result


def decode_menu_classic(data):
    offset = 0
    version, header = struct.unpack_from("<HH", data, 0)
    assert version == 0
    offset = 4 + header

    def level(depth):
        items = []
        nonlocal offset
        while True:
            flags = struct.unpack_from("<H", data, offset)[0]
            offset += 2

            def string():
                nonlocal offset
                start = offset
                while struct.unpack_from("<H", data, offset)[0] != 0:
                    offset += 2
                text = data[start:offset].decode("utf-16-le")
                offset += 2
                return text

            item = {
                "flags": flags,
                "enabled": not (flags & 0x0003),
                "checked": bool(flags & MF_CHECKED),
                "separator": bool(flags & MF_SEPARATOR),
            }
            if flags & MF_POPUP:
                item["text"] = string()
                item["children"] = level(depth + 1)
            else:
                item["command"] = struct.unpack_from("<H", data, offset)[0]
                offset += 2
                item["text"] = string()
            items.append(item)
            if flags & MF_END:
                return items

    return {"version": version, "items": level(0)}


def decode_menu_ex(data):
    offset = 0
    version, header, help_id = struct.unpack_from("<HHI", data, 0)
    assert version == 1
    offset = 4 + header

    def level(depth):
        items = []
        nonlocal offset
        while True:
            item_type, state, item_id, flags = struct.unpack_from("<IIIH", data, offset)
            offset += 14
            start = offset
            while struct.unpack_from("<H", data, offset)[0] != 0:
                offset += 2
            text = data[start:offset].decode("utf-16-le")
            offset += 2
            while offset % 4:
                offset += 1
            item = {
                "type": item_type,
                "state": state,
                "id": item_id,
                "flags": flags,
                "text": text,
                "enabled": not (state & MFS_GRAYED),
                "checked": bool(state & MFS_CHECKED),
                "separator": bool(item_type & MF_SEPARATOR),
            }
            if flags & MEX_POPUP:
                item["children"] = level(depth + 1)
            items.append(item)
            if flags & MF_END:
                return items

    return {"version": version, "help_id": help_id, "items": level(0)}


def decode_accel(data):
    entries = []
    for offset in range(0, len(data), 6):
        flags, key, command = struct.unpack_from("<BxHH", data, offset)
        entries.append(
            {
                "flags": flags,
                "key": key,
                "command": command,
                "virtual_key": bool(flags & FVIRTKEY),
                "shift": bool(flags & FSHIFT),
                "control": bool(flags & FCONTROL),
                "alt": bool(flags & FALT),
            }
        )
    return {"entries": entries}


FIXTURE_BUILDERS = {
    "dialog-ex.bin": build_dialog_ex,
    "dialog-classic.bin": build_dialog_classic,
    "menu-classic.bin": build_menu_classic,
    "menu-ex.bin": build_menu_ex,
    "accel.bin": build_accel,
}

FIXTURE_DECODERS = {
    "dialog-ex.bin": decode_dialog,
    "dialog-classic.bin": decode_dialog,
    "menu-classic.bin": decode_menu_classic,
    "menu-ex.bin": decode_menu_ex,
    "accel.bin": decode_accel,
}


def build_all():
    return {name: builder() for name, builder in FIXTURE_BUILDERS.items()}


def decode_all(fixtures):
    return {name: FIXTURE_DECODERS[name](data) for name, data in fixtures.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--write", action="store_true", help="write the fixtures")
    group.add_argument("--check", action="store_true", help="compare with the fixtures")
    arguments = parser.parse_args()

    fixtures = build_all()
    if arguments.write:
        FIXTURES.mkdir(parents=True, exist_ok=True)
        for name, data in fixtures.items():
            (FIXTURES / name).write_bytes(data)
        print(json.dumps(decode_all(fixtures), indent=2, sort_keys=True))
        return 0

    errors = []
    for name, data in fixtures.items():
        path = FIXTURES / name
        if not path.is_file():
            errors.append(f"{path}: missing")
            continue
        if path.read_bytes() != data:
            errors.append(f"{path}: differs from the source description")
    if errors:
        print("\n".join(errors), file=sys.stderr)
        return 1
    print(f"Checked {len(fixtures)} ui-controls fixtures.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
