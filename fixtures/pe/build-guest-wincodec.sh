#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Compile the original guest without a Windows SDK using native ARM64 tools.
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
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-wic.XXXXXX")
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
cat > ole32.def <<'DEF'
LIBRARY ole32.dll
EXPORTS
    CoInitializeEx
    CoUninitialize
    CoCreateInstance
DEF
cat > windowscodecs.def <<'DEF'
LIBRARY windowscodecs.dll
EXPORTS
    WICCreateImagingFactory_Proxy
    WICConvertBitmapSource
DEF
cat > user32.def <<'DEF'
LIBRARY user32.dll
EXPORTS
    RegisterClassExW
    CreateWindowExW
    DefWindowProcW
    DestroyWindow
DEF
cat > dxgi.def <<'DEF'
LIBRARY dxgi.dll
EXPORTS
    CreateDXGIFactory2
DEF
{
    echo 'LIBRARY xenora_graphics.dll'
    echo 'EXPORTS'
    sed -n 's/^IMPORT u32 \(Xenora[^ (]*\)(.*/    \1/p' "$here/guest-wincodec.c"
} > xenora_graphics.def
for module in kernel32 ole32 windowscodecs user32 dxgi xenora_graphics; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
blob() {
    printf 'static const unsigned char %s[] = {\n' "$1"
    od -An -v -t x1 "$2" | awk '{ for(i=1;i<=NF;i++) printf("0x%s,",$i); print "" }'
    printf '};\n'
}
{
    blob png "$root/fixtures/imaging/adam7.png"
    blob jpeg "$root/fixtures/imaging/restart420.jpg"
    blob bmp "$root/fixtures/imaging/bitfields.bmp"
    blob dds "$root/fixtures/imaging/dxt1.dds"
} > images.h
{
    blob mvp_vs "$root/fixtures/rdna2/x9-mvp-vs.bin"
    blob sample_ps "$root/fixtures/rdna2/x9-sample-ps.bin"
} > translated-shaders.h
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -I. -c "$here/guest-wincodec.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:guest-wincodec.exe guest.obj kernel32.lib ole32.lib windowscodecs.lib user32.lib dxgi.lib xenora_graphics.lib
if "$check"; then
    cmp guest-wincodec.exe "$here/guest-wincodec.exe"
else
    install -m 0644 guest-wincodec.exe "$here/guest-wincodec.exe"
fi
