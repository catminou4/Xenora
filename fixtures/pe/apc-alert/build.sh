#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the original Win32 APC alertable-wait witness.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out=${1:-"$here/apc_alert.exe"}
case "$out" in
    /*) ;;
    *) out="$PWD/$out" ;;
esac
if [ "${1:-}" = "--check" ]; then
    out="$here/apc_alert.exe"
fi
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
temp=$(mktemp -d "${TMPDIR:-/tmp}/xenora-apc.XXXXXX")
trap 'rm -rf "$temp"' EXIT
cd "$temp"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    GetCurrentThread
    QueueUserAPC
    QueueUserAPC2
    SleepEx
    Sleep
    CreateEventA
    SetEvent
    WaitForSingleObjectEx
    CloseHandle
    ExitProcess
DEF
cat > ntdll.def <<'DEF'
LIBRARY ntdll.dll
EXPORTS
    NtTestAlert
DEF
link /lib /def:kernel32.def /machine:x64 /out:kernel32.lib
link /lib /def:ntdll.def /machine:x64 /out:ntdll.lib
"$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/apc_alert.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    "/out:$out.new" guest.obj kernel32.lib ntdll.lib
if [ "${1:-}" = "--check" ]; then
    cmp "$out.new" "$out"
    rm "$out.new"
else
    mv "$out.new" "$out"
fi
