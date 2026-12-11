#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build fixtures/pe/propsys/propsys.exe with a native ARM64 clang and lld-link.
# No Rosetta, no Wine and no Windows SDK: the import libraries are generated
# from the export lists below.
#
# Usage: build.sh [--check]
#   (no argument)  rebuild and install propsys.exe next to this script
#   --check        rebuild into a scratch directory and compare byte for byte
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
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-propsys.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
DEF
cat > ole32.def <<'DEF'
LIBRARY ole32.dll
EXPORTS
    CoTaskMemAlloc
    CoTaskMemFree
    PropVariantClear
    PropVariantCopy
DEF
cat > oleaut32.def <<'DEF'
LIBRARY oleaut32.dll
EXPORTS
    SysAllocString
    SysFreeString
    SysStringLen
    VariantClear
    SafeArrayGetDim
    SafeArrayGetElement
DEF
cat > shlwapi.def <<'DEF'
LIBRARY shlwapi.dll
EXPORTS
    SHStrDupW
DEF
cat > propsys.def <<'DEF'
LIBRARY propsys.dll
EXPORTS
    PSPropertyKeyFromString
    PSStringFromPropertyKey
    PSCreateMemoryPropertyStore
    PSGetPropertyFromPropertyStorage
    PropVariantCompareEx
    PropVariantChangeType
    PropVariantToInt32
    PropVariantToUInt32
    PropVariantToInt64
    PropVariantToDouble
    PropVariantToBoolean
    PropVariantToStringAlloc
    InitPropVariantFromInt32Vector
    InitPropVariantFromStringAsVector
    VariantToPropVariant
    PropVariantToVariant
DEF
for def in kernel32 ole32 oleaut32 shlwapi propsys; do
    link /lib /def:$def.def /machine:x64 /out:$def.lib
done
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/entry.c" -o entry.obj
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -c "$here/../xaudio2-fltused.c" -o support.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:propsys.exe entry.obj support.obj kernel32.lib ole32.lib oleaut32.lib shlwapi.lib propsys.lib
if [ "${1:-}" = --check ]; then
    cmp propsys.exe "$here/propsys.exe"
else
    install -m 0644 propsys.exe "$here/propsys.exe"
fi
