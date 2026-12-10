#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
case $# in
    0) check=false ;;
    1) [ "$1" = --check ] || exit 2; check=true ;;
    *) exit 2 ;;
esac
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$here/../../.." && pwd)
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
if [ -z "${CLANG:-}" ] && [ ! -x "$clang" ]; then clang=$(command -v clang); fi
linker=$(sh "$root/scripts/find-win64-linker.sh")
for tool in "$clang" "$linker"; do sh "$root/scripts/check-native-tool.sh" "$tool"; done
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-dxbc.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
DEF
cat > d3dcompiler_47.def <<'DEF'
LIBRARY d3dcompiler_47.dll
EXPORTS
    D3DCreateBlob
    D3DReflect
    D3DGetBlobPart
    D3DStripShader
    D3DDisassemble
    D3DCompile
    D3DCompile2
DEF
for module in kernel32 d3dcompiler_47; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
# A valid checksummed container with one opaque part exercises the explicit
# refusal to classify unknown test-compiler FourCCs.
python3 - "$root/fixtures/dxbc" <<'PYTHON'
from pathlib import Path
import runpy
import struct
import sys
directory = Path(sys.argv[1])
checksum = runpy.run_path(str(directory / "generate.py"))["checksum"]
data = bytearray((directory / "compute.dxbc").read_bytes())
count = struct.unpack_from("<I", data, 28)[0]
for i in range(count):
    offset = struct.unpack_from("<I", data, 32 + i * 4)[0]
    if data[offset:offset + 4] == b"SDBG":
        data[offset:offset + 4] = b"ZZZZ"
        break
else:
    raise SystemExit("missing synthetic debug part")
data[4:20] = checksum(data[20:])
Path("opaque.dxbc").write_bytes(data)
PYTHON
blob() {
    printf 'static const unsigned char %s_dxbc[] = {\n' "$1"
    od -An -v -t x1 "$2" | awk '{ for (i=1;i<=NF;i++) printf("0x%s,",$i); print "" }'
    printf '};\n'
}
{
    for shader in compute vertex pixel; do
        blob "$shader" "$root/fixtures/dxbc/$shader.dxbc"
    done
    blob opaque opaque.dxbc
} > shaders.h
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -I. -c "$here/witness.c" -o witness.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:witness.exe witness.obj kernel32.lib d3dcompiler_47.lib
if "$check"; then
    cmp witness.exe "$here/witness.exe"
else
    install -m 0644 witness.exe "$here/witness.exe"
fi
