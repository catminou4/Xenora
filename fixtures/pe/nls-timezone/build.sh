#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the original NLS and timezone witness with native ARM64 LLVM.
set -eu

usage() {
    echo "usage: $0 [--check | <output-directory>]" >&2
    exit 2
}

case $# in
    0) check=false; dest= ;;
    1) if [ "$1" = --check ]; then check=true; dest=; else check=false; dest=$1; fi ;;
    *) usage ;;
esac

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
[ -n "$dest" ] || dest=$here
clang=${CLANG:-$(xcrun --find clang)}
linker=$(sh "$here/../../../scripts/find-win64-linker.sh")
if [ ! -x "$linker" ] && [ -z "${LLD_LINK:-}" ]; then
    linker=$(command -v lld-link || true)
fi
[ -n "$linker" ] && [ -x "$linker" ] || { echo "Native lld-link not found" >&2; exit 1; }
for tool in "$clang" "$linker"; do
    lipo "$tool" -verify_arch arm64
done

link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}

scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-nls-timezone.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"

cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    GetLastError
    GetTimeZoneInformation
    SetTimeZoneInformation
    GetDynamicTimeZoneInformation
    SetDynamicTimeZoneInformation
    GetTimeZoneInformationForYear
    SystemTimeToTzSpecificLocalTime
    TzSpecificLocalTimeToSystemTime
    FileTimeToLocalFileTime
    FileTimeToSystemTime
    SystemTimeToFileTime
    GetDateFormatA
    GetDateFormatW
    GetDateFormatEx
    GetTimeFormatA
    GetTimeFormatW
    GetTimeFormatEx
    GetDurationFormatEx
    GetNumberFormatA
    GetNumberFormatW
    GetNumberFormatEx
    GetCurrencyFormatW
    GetLocaleInfoW
    GetLocaleInfoEx
    GetCPInfoExW
    GetGeoInfoW
    EnumSystemLocalesEx
    EnumDateFormatsExEx
    CompareStringEx
    FindNLSStringEx
    LCMapStringEx
    FoldStringW
DEF
link /lib /def:kernel32.def /machine:x64 /out:kernel32.lib

cat > normaliz.def <<'DEF'
LIBRARY normaliz.dll
EXPORTS
    NormalizeString
    IsNormalizedString
    IdnToAscii
    IdnToUnicode
DEF
link /lib /def:normaliz.def /machine:x64 /out:normaliz.lib

arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/entry.c" -o entry.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:nls-timezone.exe entry.obj kernel32.lib normaliz.lib

if [ "$check" = true ]; then
    cmp nls-timezone.exe "$here/nls-timezone.exe"
elif [ "$dest" = "$here" ]; then
    install -m 0644 nls-timezone.exe "$here/nls-timezone.exe"
else
    mkdir -p "$dest"
    install -m 0644 nls-timezone.exe "$dest/nls-timezone.exe"
fi
