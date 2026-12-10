#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the original ole32 structured-storage witness.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out=${1:-"$here/ole32-cfb-storage.exe"}
case "$out" in
    /*) ;;
    *) out="$PWD/$out" ;;
esac
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
linker=$(sh "$here/../../../scripts/find-win64-linker.sh")
for tool in "$clang" "$linker"; do
    case "$(file -bL "$tool")" in
        *arm64*) ;;
        *) echo "Expected a native ARM64 tool: $tool" >&2; exit 1 ;;
    esac
done
link() {
    case "${linker##*/}" in
        rust-lld) "$linker" -flavor link "$@" ;;
        *) "$linker" "$@" ;;
    esac
}
temp=$(mktemp -d "${TMPDIR:-/tmp}/xenora-olewit.XXXXXX")
trap 'rm -rf "$temp"' EXIT
cd "$temp"
cat > ole32.def <<'DEF'
LIBRARY ole32.dll
EXPORTS
    StgCreateDocfile
    StgOpenStorage
    StgCreateStorageEx
    StgOpenStorageEx
    StgIsStorageFile
    CreateILockBytesOnHGlobal
    GetHGlobalFromILockBytes
    StgCreateDocfileOnILockBytes
    StgOpenStorageOnILockBytes
    StgIsStorageILockBytes
    WriteClassStg
    ReadClassStg
    WriteFmtUserTypeStg
    ReadFmtUserTypeStg
    CoTaskMemAlloc
    CoTaskMemFree
DEF
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    GlobalAlloc
    GlobalFree
    CreateFileA
    WriteFile
    CloseHandle
    ExitProcess
DEF
link /lib /def:ole32.def /machine:x64 /out:ole32.lib
link /lib /def:kernel32.def /machine:x64 /out:kernel32.lib
"$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/witness.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    "/out:$out" guest.obj ole32.lib kernel32.lib
