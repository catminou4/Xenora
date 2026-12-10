#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Generate independent wire-layout fixtures for the supported SDDL subset.

Public specifications:
https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-dtyp/f992ad60-0fe4-4b87-9fed-beb478836861
https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-dtyp/20233ed8-a6c6-4097-aafa-dd545ed24428
https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-dtyp/c79a383c-2b3f-4655-abe7-dcbb7ce0cfbe
https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-dtyp/7d4dac05-9cef-4563-a058-f108abecce1d
https://learn.microsoft.com/en-us/windows/win32/secauthz/ace-strings
https://learn.microsoft.com/en-us/windows/win32/secauthz/security-descriptor-string-format

Fixture layout is owner, group, SACL, DACL. MS-DTYP permits other orders.
The fixtures contain synthetic principals and no OS-generated material.
"""
import argparse
from pathlib import Path
import struct
import uuid

# Pair textual tokens with independently assigned wire values.
SID_ALIASES = {
    "SY": (5, (18,)),
    "BA": (5, (32, 544)),
    "BU": (5, (32, 545)),
    "WD": (1, (0,)),
    "AU": (5, (11,)),
    "AC": (15, (2, 1)),
    "HI": (16, (12288,)),
    "ME": (16, (8192,)),
}
ACE_TYPE = {"A": 0, "D": 1, "AU": 2, "OA": 5, "OD": 6, "OU": 7, "ML": 17}
ACE_FLAGS = {"OI": 1, "CI": 2, "NP": 4, "IO": 8, "ID": 16, "SA": 64, "FA": 128}
RIGHTS = {
    "GA": 0x10000000, "GR": 0x80000000, "GW": 0x40000000, "GX": 0x20000000,
    "FA": 0x1F01FF, "FR": 0x120089, "FW": 0x120116, "FX": 0x1200A0,
    "KA": 0xF003F, "KR": 0x20019, "KW": 0x20006, "KE": 0x20019,
    "SD": 0x10000, "RC": 0x20000, "WD": 0x40000, "WO": 0x80000,
    "NR": 2, "NW": 1, "NX": 4,
}


def sid(text):
    if text in SID_ALIASES:
        authority, subs = SID_ALIASES[text]
    else:
        kind, revision, authority_text, *sub_text = text.split("-")
        assert kind == "S" and revision == "1"
        authority = int(authority_text, 0)
        subs = tuple(int(item) for item in sub_text)
    assert 0 <= authority < (1 << 48) and len(subs) <= 15
    return (
        bytes((1, len(subs)))
        + authority.to_bytes(6, "big")
        + b"".join(struct.pack("<I", n) for n in subs)
    )


def bit_mask(field, mapping):
    assert len(field) % 2 == 0
    mask = 0
    for index in range(0, len(field), 2):
        mask |= mapping[field[index:index + 2]]
    return mask


def normalized_ace_kind(fields):
    kind, _, _, object_guid, inherited_guid, _ = fields
    # Microsoft Learn, ACE Strings (linked above), explicitly documents
    # conversion of OA to A when neither GUID is supplied. It specifies
    # OD and OU type mappings without giving the analogous conversion rule.
    # MS-DTYP permits zero object flags on binary OD/OU entries.
    return "A" if kind == "OA" and not object_guid and not inherited_guid else kind


def ace(fields):
    _, flag_tokens, rights, object_guid, inherited_guid, principal = fields
    kind = normalized_ace_kind(fields)
    mask = int(rights, 16) if rights.startswith("0x") else bit_mask(rights, RIGHTS)
    payload = struct.pack("<I", mask)
    if kind in ("OA", "OD", "OU"):
        flags = bool(object_guid) | (bool(inherited_guid) << 1)
        payload += struct.pack("<I", flags)
        for guid in (object_guid, inherited_guid):
            if guid:
                payload += uuid.UUID(guid).bytes_le
    else:
        assert not object_guid and not inherited_guid
    payload += sid(principal)
    return struct.pack("<BBH", ACE_TYPE[kind], bit_mask(flag_tokens, ACE_FLAGS), len(payload) + 4) + payload


def acl(entries):
    version = 4 if any(normalized_ace_kind(e) in ("OA", "OD", "OU") for e in entries) else 2
    body = b"".join(ace(fields) for fields in entries)
    return struct.pack("<BBHHH", version, 0, 8 + len(body), len(entries), 0) + body


def descriptor(owner, group, dacl, sacl, dflags="", sflags=""):
    """Use structured input to independently generate SDDL and its wire bytes.

    None denotes an absent ACL, the string NULL denotes a present null ACL,
    and a tuple (including the empty tuple) denotes a concrete ACL.
    """
    control = 0x8000
    text = ("O:" + owner if owner else "") + ("G:" + group if group else "")
    for name, entries, flags, present, bits in (
        ("D", dacl, dflags, 4, (0x1000, 0x400, 0x100)),
        ("S", sacl, sflags, 16, (0x2000, 0x800, 0x200)),
    ):
        if entries is None:
            assert not flags
            continue
        control |= present
        for token, value in zip(("P", "AI", "AR"), bits):
            if token in flags:
                control |= value
        body = "NO_ACCESS_CONTROL" if entries == "NULL" else "".join(
            "(" + ";".join(fields) + ")" for fields in entries
        )
        text += name + ":" + flags + body
    parts = (
        sid(owner) if owner else b"",
        sid(group) if group else b"",
        acl(sacl) if sacl is not None and sacl != "NULL" else b"",
        acl(dacl) if dacl is not None and dacl != "NULL" else b"",
    )
    offset = 20
    offsets = []
    for part in parts:
        offsets.append(offset if part else 0)
        offset += len(part)
    binary = struct.pack("<BBHIIII", 1, 0, control, *offsets) + b"".join(parts)
    return text, binary


def cases():
    for dacl in (None, "NULL", ()):
        for sacl in (None, "NULL", ()):
            yield descriptor("SY", "BA", dacl, sacl)

    guid1 = "{00112233-4455-6677-8899-aabbccddeeff}"
    guid2 = "{fedcba98-7654-3210-ffff-000102030405}"
    # Exercise each object GUID presence combination, independent masks,
    # explicit and inherited ACE flags, plus an audit and integrity label.
    for index, (object_guid, inherited_guid) in enumerate(
        (("", ""), (guid1, ""), ("", guid2), (guid1, guid2))
    ):
        for rights in ("GAGX", "FRFW", "KAKR", "SDRCWDWO", "0x01234567", "GRGW"):
            dacl = (
                ("D", "", "GW", "", "", "WD"),
                ("OD", "OICINP", rights, object_guid, inherited_guid, "AU"),
                ("OA", "CIIO", "GR", object_guid, inherited_guid, "BA"),
                ("A", "ID", "FX", "", "", "BU"),
                ("A", "", "0x000000ff", "", "", "AC"),
            )
            sacl = (
                ("AU", "SAFA", "GR", "", "", "WD"),
                ("ML", "", "NWNXNR", "", "", "HI" if index % 2 else "ME"),
            )
            yield descriptor("SY", "S-1-5-21-100-200-300-513", dacl, sacl, "PAI", "AR")

    # Full-width authority and maximum subauthority count.
    yield descriptor("S-1-0x123456789abc-" + "-".join(str(n) for n in range(15)),
                     "S-1-5-4294967295", (), None)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify the checked-in fixture")
    args = parser.parse_args()
    output = Path(__file__).with_name("dtyp_sddl_oracle.tsv")
    rows = "".join(f"{text}\t{binary.hex()}\n" for text, binary in cases())
    if args.check:
        if output.read_text(encoding="ascii") != rows:
            raise SystemExit("fixture differs from independent oracle")
    else:
        output.write_text(rows, encoding="ascii")
    print(f"{len(rows.splitlines())} independent SDDL/wire fixtures")


if __name__ == "__main__":
    main()
