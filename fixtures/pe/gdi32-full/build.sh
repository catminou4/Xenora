#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build original PE32+ witness using a native compiler and linker.
set -eu
case $# in
    0) check=false ;;
    1) [ "$1" = --check ] || exit 2; check=true ;;
    *) exit 2 ;;
esac
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=${XENORA_ROOT:-$(CDPATH= cd -- "$here/../../.." && pwd)}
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
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-gdi32.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
import_library() {
    module=$1
    shift
    {
        printf 'LIBRARY %s.dll\nEXPORTS\n' "$module"
        printf '    %s\n' "$@"
    } > "$module.def"
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
}
import_library kernel32 ExitProcess
import_library user32 RegisterClassExW CreateWindowExW DefWindowProcW ShowWindow DestroyWindow \
    InvalidateRect ValidateRect InvalidateRgn ValidateRgn GetUpdateRect GetUpdateRgn RedrawWindow \
    UpdateWindow BeginPaint EndPaint GetDC GetDCEx ReleaseDC \
    PostMessageW GetMessageW DispatchMessageW PeekMessageW DrawTextW
import_library gdi32 CreateCompatibleDC DeleteDC CreateDIBSection DeleteObject SelectObject \
    GetPixel GetDIBits CreateSolidBrush PatBlt BitBlt StretchDIBits AlphaBlend \
    SetStretchBltMode CreatePolygonRgn CreateEllipticRgn CreateRectRgn CombineRgn EqualRgn SelectClipRgn \
    SaveDC RestoreDC BeginPath MoveToEx PolyBezierTo LineTo CloseFigure EndPath FillPath \
    CreateFontIndirectW SetBkMode SetTextColor ExtTextOutW
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/witness.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:gdi32-full.exe guest.obj kernel32.lib user32.lib gdi32.lib
if "$check"; then
    cmp gdi32-full.exe "$here/gdi32-full.exe"
else
    install -m 0644 gdi32-full.exe "$here/gdi32-full.exe"
fi
