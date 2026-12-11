#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
if [ -z "${CLANG:-}" ] && [ ! -x "$clang" ]; then
    clang=$(xcrun --find clang)
fi
linker=$(sh "$here/../../../scripts/find-win64-linker.sh")
for tool in "$clang" "$linker"; do
    [ -x "$tool" ] && lipo "$tool" -verify_arch arm64 || {
        echo "Native ARM64 tool required: $tool" >&2
        exit 1
    }
done
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-x3daudio-spatial.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
printf 'LIBRARY kernel32.dll\nEXPORTS\n    ExitProcess\n    Sleep\n' > kernel32.def
printf 'LIBRARY xaudio2_9.dll\nEXPORTS\n    XAudio2Create\n' > xaudio2_9.def
printf 'LIBRARY xapofx1_5.dll\nEXPORTS\n    CreateFX\n' > xapofx1_5.def
printf 'LIBRARY x3daudio1_7.dll\nEXPORTS\n    X3DAudioInitialize\n    X3DAudioCalculate\n' > x3daudio1_7.def
for def in kernel32 xaudio2_9 xapofx1_5 x3daudio1_7; do
    link /lib /def:$def.def /machine:x64 /out:$def.lib
done
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -I"$here" -c "$here/entry.c" -o entry.obj
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -c "$here/../xaudio2-fltused.c" -o support.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:x3daudio-spatial.exe entry.obj support.obj kernel32.lib xaudio2_9.lib xapofx1_5.lib x3daudio1_7.lib
if [ "${1:-}" = --check ]; then
    cmp x3daudio-spatial.exe "$here/x3daudio-spatial.exe"
else
    install -m 0644 x3daudio-spatial.exe "$here/x3daudio-spatial.exe"
fi
