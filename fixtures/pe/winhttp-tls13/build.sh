#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Rebuild the original freestanding x86-64 witness using native ARM64 tools.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo=$(CDPATH= cd -- "$here/../../.." && pwd)
out=$here
check=false
case $# in
    0) ;;
    1) if [ "$1" = --check ]; then check=true; else out=$1; fi ;;
    *) echo "usage: $0 [--check | OUTPUT_DIRECTORY]" >&2; exit 2 ;;
esac
mkdir -p "$out"
out=$(CDPATH= cd -- "$out" && pwd)
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
if [ ! -x "$clang" ]; then clang=$(command -v clang); fi
linker=$(sh "$repo/scripts/find-win64-linker.sh")
python=$(command -v python3)
for tool in "$clang" "$linker" "$python"; do
    sh "$repo/scripts/check-native-tool.sh" "$tool"
done
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}
tmp=$(mktemp -d "${TMPDIR:-/tmp}/xenora-winhttp-tls13.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
cd "$tmp"
cat > winhttp.def <<'DEF'
LIBRARY winhttp.dll
EXPORTS
    WinHttpOpen
    WinHttpConnect
    WinHttpOpenRequest
    WinHttpSetStatusCallback
    WinHttpSetOption
    WinHttpQueryOption
    WinHttpSendRequest
    WinHttpReceiveResponse
    WinHttpQueryHeaders
    WinHttpReadData
    WinHttpQueryAuthSchemes
    WinHttpSetCredentials
    WinHttpCloseHandle
    WinHttpWebSocketCompleteUpgrade
    WinHttpWebSocketSend
    WinHttpWebSocketReceive
    WinHttpWebSocketClose
    WinHttpWebSocketQueryCloseStatus
DEF
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    GetCommandLineA
    GetLastError
    LocalFree
DEF
cat > crypt32.def <<'DEF'
LIBRARY crypt32.dll
EXPORTS
    CertOpenStore
    CertCloseStore
    CertAddEncodedCertificateToStore
DEF
for dll in winhttp kernel32 crypt32; do
    link /lib "/def:$dll.def" /machine:x64 "/out:$dll.lib"
done
arch -arm64 "$python" - "$repo/fixtures/pki/ed25519-root.der" <<'PY'
from pathlib import Path
import sys
root = Path(sys.argv[1]).read_bytes()
lines = ["static const u8 root_der[] = {"]
for offset in range(0, len(root), 16):
    lines.append("    " + ", ".join(f"0x{byte:02x}" for byte in root[offset:offset + 16]) + ",")
lines.append("};")
Path("root.h").write_text("\n".join(lines) + "\n")
PY
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c11 -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -mno-sse -mno-sse2 -I "$tmp" -c "$here/witness.c" -o witness.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:witness.exe witness.obj winhttp.lib kernel32.lib crypt32.lib
if "$check"; then cmp witness.exe "$here/witness.exe"; else install -m 0644 witness.exe "$out/witness.exe"; fi
