#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Cross-compile the original guest without a Windows SDK.
set -eu
case $# in
    0) check=false ;;
    1) [ "$1" = --check ] || exit 2; check=true ;;
    *) exit 2 ;;
esac
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$here/../.." && pwd)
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
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-dxgi.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    WaitForSingleObject
    CloseHandle
DEF
cat > user32.def <<'DEF'
LIBRARY user32.dll
EXPORTS
    RegisterClassExW
    CreateWindowExW
    DefWindowProcW
    GetClientRect
    MoveWindow
    DestroyWindow
    PostMessageW
    GetMessageW
    DispatchMessageW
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
{
    echo 'LIBRARY xenora_graphics.dll'
    echo 'EXPORTS'
    sed -n 's/^IMPORT u32 \(Xenora[^ (]*\)(.*/    \1/p' "$here/guest-dxgi-present.c"
} > xenora_graphics.def
for module in kernel32 user32 dxgi d3d11 xenora_graphics; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
shader() {
    printf 'static const unsigned char %s[] = {\n' "$1"
    od -An -v -t x1 "$root/fixtures/rdna2/$2.bin" | awk '{ for(i=1;i<=NF;i++) printf("0x%s,",$i); print "" }'
    printf '};\n'
}
{
    shader position_vs x9-constant-vs
    shader cbv_ps x9-cbv-ps
} > translated-shaders.h
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -I. -c "$here/guest-dxgi-present.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:guest-dxgi-present.exe guest.obj kernel32.lib user32.lib dxgi.lib d3d11.lib xenora_graphics.lib
if "$check"; then
    cmp guest-dxgi-present.exe "$here/guest-dxgi-present.exe"
else
    install -m 0644 guest-dxgi-present.exe "$here/guest-dxgi-present.exe"
fi
