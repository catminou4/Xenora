#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Embed the original generated PKI bytes in the guest."""
from pathlib import Path
import re
import sys

pki = Path(sys.argv[1])
names = (
    "ed25519-root.der", "ed25519-server.der", "ed25519-server.key",
    "ed25519-client.der", "ed25519-client.key", "root.der", "intermediate.der",
    "server.der", "server-p256.key",
)
header = ["/* Generated original synthetic vectors. */"]
for name in names:
    content = (pki / name).read_bytes()
    header.append(f"static const BYTE {re.sub(r'[^a-zA-Z0-9]', '_', name)}[] = {{")
    for offset in range(0, len(content), 16):
        header.append("    " + ", ".join(f"0x{b:02x}" for b in content[offset:offset + 16]) + ",")
    header.append("};")
Path("vectors.h").write_text("\n".join(header) + "\n")
