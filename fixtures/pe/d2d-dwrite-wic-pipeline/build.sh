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
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-d2d-wic.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    CreateFileW
    WriteFile
    CloseHandle
DEF
cat > user32.def <<'DEF'
LIBRARY user32.dll
EXPORTS
    RegisterClassExW
    CreateWindowExW
    DefWindowProcW
DEF
cat > dxgi.def <<'DEF'
LIBRARY dxgi.dll
EXPORTS
    CreateDXGIFactory2
DEF
cat > dwrite.def <<'DEF'
LIBRARY dwrite.dll
EXPORTS
    DWriteCreateFactory
DEF
cat > d2d1.def <<'DEF'
LIBRARY d2d1.dll
EXPORTS
    D2D1CreateFactory
DEF
cat > xenora_graphics.def <<'DEF'
LIBRARY xenora_graphics.dll
EXPORTS
    XenoraCreateDevice
    XenoraCreateCommandQueue
DEF
cat > windowscodecs.def <<'DEF'
LIBRARY windowscodecs.dll
EXPORTS
    WICCreateImagingFactory_Proxy
DEF
for module in kernel32 user32 dxgi dwrite d2d1 xenora_graphics windowscodecs; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/entry.c" -o guest.obj
link /entry:mainCRTStartup /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:guest.exe guest.obj kernel32.lib user32.lib dxgi.lib dwrite.lib d2d1.lib xenora_graphics.lib windowscodecs.lib
if "$check"; then
    python3 "$here/generate_images.py" --check
    cmp guest.exe "$here/guest.exe"
else
    python3 "$here/generate_images.py"
    install -m 0644 guest.exe "$here/guest.exe"
fi
