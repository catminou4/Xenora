#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Rewrite pinned Project Wycheproof JSON vectors as tab-separated text.

The upstream vectors are Apache-2.0 (see LICENSE-APACHE-2.0 and README.md).
This script changes the container format only: every hexadecimal value,
result and flag is copied unchanged. Run `convert.py SOURCE_DIRECTORY` to
rewrite the files beside this script, or add `--check` to compare them.
"""
import argparse
import hashlib
import json
import pathlib
import sys

COMMIT = "c0cfeee0654850a5f407628a00381e6e685227cd"
SOURCES = {
    "chacha20_poly1305_test": "fe61d25f90e1bde4461d00eafe61049e5f29bd999f36b766df9cda90906ad53d",
    "xchacha20_poly1305_test": "a79de072571b90eb40c3a63ce0c7f75dcb4b62323c8870228e1f61dcc61d63a9",
    "ed25519_test": "ea80ffebac085e21cb9d3e903e7fa2b448d96702da5b31f061d0b83b430b74b3",
    "ecdsa_secp384r1_sha384_test": "8a5b3ae1760975143414811f13588c24d951d9d8c904195087ba327591dfe9cc",
    "x25519_test": "35c3f5231cf25cc640b524d403461deee9e49441d5d915a3a25b2c8ff5adbe7d",
}


def field(value):
    return value if value else "-"


def row(test, *names):
    flags = ",".join(test.get("flags", []))
    values = [str(test["tcId"]), test["result"], field(flags)]
    return "\t".join(["T", *values, *(field(test[name]) for name in names)])


def convert(name, document):
    lines = [
        f"# Converted from testvectors_v1/{name}.json, C2SP/wycheproof {COMMIT}.",
        "# Apache-2.0. Container format changed by convert.py; values unchanged.",
    ]
    for group in document["testGroups"]:
        if name.endswith("chacha20_poly1305_test"):
            lines += [row(t, "key", "iv", "aad", "msg", "ct", "tag") for t in group["tests"]]
        elif name == "x25519_test":
            lines += [row(t, "public", "private", "shared") for t in group["tests"]]
        else:
            key = group["publicKeyDer"]
            lines.append(f"K\t{key}")
            lines += [row(t, "msg", "sig") for t in group["tests"]]
    count = sum(len(group["tests"]) for group in document["testGroups"])
    assert count == document["numberOfTests"], name
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("source", type=pathlib.Path)
    parser.add_argument("--check", action="store_true")
    arguments = parser.parse_args()
    here = pathlib.Path(__file__).resolve().parent
    stale = []
    for name, expected in SOURCES.items():
        data = (arguments.source / f"{name}.json").read_bytes()
        if hashlib.sha256(data).hexdigest() != expected:
            sys.exit(f"{name}.json does not match the pinned upstream digest")
        text = convert(name, json.loads(data))
        target = here / f"{name}.tsv"
        if arguments.check:
            if not target.exists() or target.read_text("utf-8") != text:
                stale.append(target.name)
        else:
            target.write_text(text, "utf-8")
    if stale:
        sys.exit("stale converted vectors: " + ", ".join(stale))


if __name__ == "__main__":
    main()
