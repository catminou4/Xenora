#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Reproduce the stored-block GDeflate vectors used by this witness.

The bit-level container encoder is shared with the established DirectStorage
GPU vector generator. The witness fixture needs only compressed bytes because
witness.c derives plaintext independently; the direct loader test also keeps
the exact plaintext vectors beside its compressed inputs."""
import runpy
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
GENERATOR = runpy.run_path(str(HERE.parent / "gen-dstorage-gpu-vectors.py"))

def outputs():
    for stem, function in [("gmip0", "mip0_payload"), ("gmips", "mip_chain_payload")]:
        plain = GENERATOR[function]()
        compressed = GENERATOR["tiled_stream"](plain)
        yield HERE / f"{stem}.gd", compressed
        loader = ROOT / "crates/loader/tests/dstorage-zstd-vectors"
        yield loader / f"{stem}.gd", compressed
        yield loader / f"{stem}.plain", plain

def main():
    check = "--check" in sys.argv[1:]
    if len(sys.argv) > 2 or (len(sys.argv) == 2 and not check):
        raise SystemExit("usage: generate-gdeflate.py [--check]")
    stale = []
    for path, data in outputs():
        if check:
            if not path.exists() or path.read_bytes() != data:
                stale.append(str(path))
        else:
            path.write_bytes(data)
    if stale:
        raise SystemExit("stale GDeflate vectors: " + ", ".join(stale))

if __name__ == "__main__":
    main()
