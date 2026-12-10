#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Embed original generated PKI and PE fixture bytes in the guest."""
from pathlib import Path
import re
import sys

pki = Path(sys.argv[1])
signed = bytearray(Path("signed-target.exe").read_bytes())
marker = b"Xenora synthetic signed target"
offset = signed.find(marker)
if offset < 0 or signed.find(marker, offset + 1) >= 0:
    raise SystemExit("expected exactly one original signed marker")
signed[offset] ^= 1
Path("altered-target.exe").write_bytes(signed)

files = [pki / name for name in (
    "root.der", "intermediate.der", "server.der", "server-p256.key",
    "server-rsa.der", "server-rsa.key", "code-signing.der", "expired.der",
    "untrusted-root.der", "untrusted-leaf.der", "encapsulated.p7",
    "detached.p7", "message.bin",
)]
files.extend(Path(name) for name in (
    "signed-target.exe", "altered-target.exe", "unsigned-target.exe",
))
# DER name (one RDN, CN encoded as UTF8String), from the documented fixture subject.
def name(cn):
    attribute = b"\x06\x03\x55\x04\x03\x0c" + bytes([len(cn)]) + cn
    attribute = b"\x30" + bytes([len(attribute)]) + attribute
    rdn = b"\x31" + bytes([len(attribute)]) + attribute
    return b"\x30" + bytes([len(rdn)]) + rdn


intermediate_name = name(b"Xenora test intermediate")
server_subject = name(b"Xenora test TLS server")
server_cert = (pki / "server.der").read_bytes()
# SubjectPublicKeyInfo ends in the 65-byte uncompressed point in a DER BIT STRING.
spki_prefix = bytes.fromhex("301306072a8648ce3d020106082a8648ce3d03010703420004")
index = server_cert.index(spki_prefix) + len(spki_prefix) - 1
server_public_key = server_cert[index:index + 65]


def emit(name, content, lines):
    lines.append(f"static const BYTE {name}[] = {{")
    for offset in range(0, len(content), 16):
        lines.append("    " + ", ".join(f"0x{b:02x}" for b in content[offset:offset + 16]) + ",")
    lines.append("};")


header = ["/* Generated original synthetic vectors. */"]
for file in files:
    emit(re.sub(r"[^a-zA-Z0-9]", "_", file.name), file.read_bytes(), header)
emit("intermediate_name", intermediate_name, header)
emit("server_subject", server_subject, header)
emit("server_public_key", server_public_key, header)
Path("vectors.h").write_text("\n".join(header) + "\n")
