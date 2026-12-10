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
if "$check"; then python3 "$here/generate.py" --check; else python3 "$here/generate.py"; fi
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
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-d3d11-game.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    Sleep
DEF
cat > user32.def <<'DEF'
LIBRARY user32.dll
EXPORTS
    RegisterClassExW
    CreateWindowExW
    DefWindowProcW
    DestroyWindow
DEF
cat > d3d11.def <<'DEF'
LIBRARY d3d11.dll
EXPORTS
    D3D11CreateDevice
DEF
cat > dxgi.def <<'DEF'
LIBRARY dxgi.dll
EXPORTS
    CreateDXGIFactory2
DEF
for module in kernel32 user32 d3d11 dxgi; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
blob() {
    printf 'static const unsigned char %s_dxbc[] = {\n' "$1"
    od -An -v -t x1 "$2" | awk '{ for(i=1;i<=NF;i++) printf("0x%s,",$i); print "" }'
    printf '};\n'
}
{
    blob compute "$here/compute.dxbc"
    blob counter "$here/counter.dxbc"
    blob vertex "$here/vertex.dxbc"
    blob mrt "$here/mrt.dxbc"
    blob post "$here/post.dxbc"
    blob depth "$here/depth.dxbc"
    blob sample_compute "$here/sample-compute.dxbc"
    blob stage_vertex "$here/stage-vertex.dxbc"
    blob stage_pixel "$here/stage-pixel.dxbc"
    blob post_vertex "$root/fixtures/dxbc/vertex.dxbc"
} > shaders.h
build_witness() {
    case_id=$1
    filename=$2
    arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
        -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
        "-DNEGATIVE_CASE=$case_id" -I. -c "$here/witness.c" -o witness.obj
    link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
        "/out:$filename" witness.obj kernel32.lib user32.lib d3d11.lib dxgi.lib
    if "$check"; then
        cmp "$filename" "$here/$filename"
    else
        install -m 0644 "$filename" "$here/$filename"
    fi
}
build_witness 0 witness.exe
build_witness 1 retired-list.exe
build_witness 2 wrong-device.exe
build_witness 3 mismatched-attachments.exe
