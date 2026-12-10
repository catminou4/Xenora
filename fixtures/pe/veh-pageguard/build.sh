#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the original Win32 vectored exception and PAGE_GUARD witness.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out=${1:-"$here/veh_pageguard.exe"}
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
temp=$(mktemp -d "${TMPDIR:-/tmp}/xenora-veh.XXXXXX")
trap 'rm -rf "$temp"' EXIT
cd "$temp"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    AddVectoredExceptionHandler
    RemoveVectoredExceptionHandler
    AddVectoredContinueHandler
    RemoveVectoredContinueHandler
    VirtualAlloc
    VirtualProtect
    VirtualQuery
    GetLastError
    SetLastError
    ExitProcess
DEF
cat > vcruntime140.def <<'DEF'
LIBRARY vcruntime140.dll
EXPORTS
    __C_specific_handler
DEF
cat > ntdll.def <<'DEF'
LIBRARY ntdll.dll
EXPORTS
    RtlAddVectoredExceptionHandler
DEF
for module in kernel32 vcruntime140 ntdll; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
"$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/veh_pageguard.c" -o guest.obj
"$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/veh_invalid_rip.c" -o invalid.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    "/out:$out" guest.obj kernel32.lib vcruntime140.lib
case "$out" in
    */veh_pageguard.exe) invalid_out="${out%veh_pageguard.exe}veh_invalid_rip.exe" ;;
    *) invalid_out="$out.invalid.exe" ;;
esac
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    "/out:$invalid_out" invalid.obj kernel32.lib vcruntime140.lib ntdll.lib
