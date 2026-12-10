#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build original Win64 guest code with native ARM64 LLVM.
set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out=$1
mkdir -p "$out"
out=$(CDPATH= cd -- "$out" && pwd)
clang=${CLANG:-$(xcrun --find clang)}
linker=$(sh "$here/../../../scripts/find-win64-linker.sh")
lipo "$clang" -verify_arch arm64

link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}

tmp=$(mktemp -d "${TMPDIR:-/tmp}/xenora-winhttp-async.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"

cat > winhttp.def <<'DEF'
LIBRARY winhttp.dll
EXPORTS
    WinHttpCheckPlatform
    WinHttpOpen
    WinHttpConnect
    WinHttpOpenRequest
    WinHttpSetStatusCallback
    WinHttpSetOption
    WinHttpSetTimeouts
    WinHttpSendRequest
    WinHttpWriteData
    WinHttpReceiveResponse
    WinHttpQueryHeaders
    WinHttpQueryDataAvailable
    WinHttpReadData
    WinHttpCloseHandle
    WinHttpWebSocketCompleteUpgrade
    WinHttpWebSocketSend
    WinHttpWebSocketReceive
    WinHttpWebSocketShutdown
    WinHttpWebSocketClose
    WinHttpWebSocketQueryCloseStatus
DEF
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    GetCommandLineA
    GetLastError
DEF
for module in winhttp kernel32; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done

arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/async.c" -o async.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /base:0x150000000 "/out:$out/winhttp-async.exe" async.obj winhttp.lib kernel32.lib
