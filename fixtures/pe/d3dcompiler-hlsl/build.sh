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
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-hlsl.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
DEF
cat > d3d11.def <<'DEF'
LIBRARY d3d11.dll
EXPORTS
    D3D11CreateDevice
DEF
cat > d3dcompiler_47.def <<'DEF'
LIBRARY d3dcompiler_47.dll
EXPORTS
    D3DReflect
    D3DDisassemble
    D3DCompile
    D3DCompile2
    D3DCompileFromFile
    D3DPreprocess
DEF
for module in kernel32 d3d11 d3dcompiler_47; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/witness.c" -o witness.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:witness.exe witness.obj kernel32.lib d3d11.lib d3dcompiler_47.lib
if "$check"; then
    cmp witness.exe "$here/witness.exe"
else
    install -m 0644 witness.exe "$here/witness.exe"
fi
