#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out=${1:?usage: build.sh OUTPUT_DIRECTORY}
mkdir -p "$out"
out=$(CDPATH= cd -- "$out" && pwd)
clang=${CLANG:-$(xcrun --find clang++)}
linker=$(sh "$here/../../../scripts/find-win64-linker.sh")
compile() {
    arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c++17 -O1 -Wall -Wextra \
        -ffreestanding -fno-builtin -fno-rtti -fno-exceptions -fno-stack-protector \
        -fno-vectorize -fno-slp-vectorize -fno-optimize-sibling-calls -funwind-tables "$@"
}
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-dbghelp-pdb.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
printf '%s\n' 'LIBRARY kernel32.dll' EXPORTS ExitProcess GetCurrentProcess GetModuleHandleA \
    CreateFileA CreateDirectoryA WriteFile CloseHandle GetCurrentThread RtlCaptureContext > kernel32.def
printf '%s\n' 'LIBRARY dbghelp.dll' EXPORTS SymInitialize SymCleanup SymSetSearchPathW SymGetSearchPathW \
    SymFromName SymFromAddr SymGetLineFromAddr64 SymGetModuleInfo64 ImageNtHeader ImageRvaToVa \
    SymEnumSymbols SymSetOptions SymLoadModuleExW StackWalk64 > dbghelp.def
case "${linker##*/}" in
    rust-lld) arch -arm64 "$linker" -flavor link /lib /machine:x64 /def:kernel32.def /out:kernel32.lib
        arch -arm64 "$linker" -flavor link /lib /machine:x64 /def:dbghelp.def /out:dbghelp.lib ;;
    *) arch -arm64 "$linker" /lib /machine:x64 /def:kernel32.def /out:kernel32.lib
        arch -arm64 "$linker" /lib /machine:x64 /def:dbghelp.def /out:dbghelp.lib ;;
esac
compile -c "$here/entry.cpp" -o entry.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:123456788 /machine:x64 \
    /base:0x150000000 "/out:$out/dbghelp_pdb.exe" "/map:$out/dbghelp_pdb.exe.map" \
    entry.obj kernel32.lib dbghelp.lib
python3 "$here/patch.py" "$out/dbghelp_pdb.exe" "$out"
