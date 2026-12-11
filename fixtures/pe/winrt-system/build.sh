#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
mode=${1:?usage: build.sh OUTPUT_DIRECTORY or --check}
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-winrt-system.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
if [ "$mode" = --check ]; then
    out=$scratch
else
    mkdir -p "$mode"
    out=$(cd -- "$mode" && pwd)
fi
clang=${CLANG:-$(xcrun --find clang)}
linker=$(sh "$here/../../../scripts/find-win64-linker.sh")
test "$(uname -m)" = arm64
for tool in "$clang" "$linker"; do
    file -L "$tool"
    lipo -archs "$tool"
    lipo "$tool" -verify_arch arm64
    otool -L "$tool"
done
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}
cd "$scratch"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
DEF
cat > combase.def <<'DEF'
LIBRARY combase.dll
EXPORTS
    RoInitialize
    RoUninitialize
    RoGetActivationFactory
    RoActivateInstance
    WindowsCreateString
    WindowsDeleteString
    WindowsGetStringRawBuffer
DEF
cat > ole32.def <<'DEF'
LIBRARY ole32.dll
EXPORTS
    CoTaskMemFree
DEF
cat > fixture.def <<'DEF'
LIBRARY xenora_winrt_system_witness.dll
EXPORTS
    InjectGamepad
DEF
for library in kernel32 combase ole32 fixture; do
    link /lib /machine:x64 "/def:$library.def" "/out:$library.lib"
done
build() {
    target=$1
    arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c++20 -O1 -Wall -Wextra -Werror \
        -ffreestanding -fno-builtin -fno-exceptions -fno-rtti -fno-stack-protector \
        -fno-vectorize -fno-slp-vectorize -c "$here/guest.cpp" -o "$scratch/guest.obj"
    link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
        "/out:$target" guest.obj kernel32.lib combase.lib ole32.lib fixture.lib
}
build "$out/winrt-system.exe"
if [ "$mode" = --check ]; then
    build "$scratch/reproduced.exe"
    cmp "$out/winrt-system.exe" "$scratch/reproduced.exe"
    file "$out/winrt-system.exe"
fi
