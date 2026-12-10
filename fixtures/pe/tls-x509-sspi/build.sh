#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Rebuild the original freestanding x86-64 witness using native ARM64 tools.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo=$(CDPATH= cd -- "$here/../../.." && pwd)
check=false
out=$here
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
compile() {
    arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c11 -O1 \
        -Wall -Wextra -Werror -ffreestanding -fno-builtin -fno-stack-protector \
        -fno-vectorize -fno-slp-vectorize -mno-sse -mno-sse2 "$@"
}
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-tls-guest.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    CreateFileW
    WriteFile
    CloseHandle
    GetLastError
    GetSystemTimeAsFileTime
DEF
cat > crypt32.def <<'DEF'
LIBRARY crypt32.dll
EXPORTS
    CertOpenStore
    CertCloseStore
    CertAddEncodedCertificateToStore
    CertFreeCertificateContext
    CertGetNameStringW
    CertFindCertificateInStore
    CertGetCertificateChain
    CertFreeCertificateChain
    CertVerifyCertificateChainPolicy
    CryptVerifyMessageSignature
    CryptVerifyDetachedMessageSignature
DEF
cat > secur32.def <<'DEF'
LIBRARY secur32.dll
EXPORTS
    AcquireCredentialsHandleW
    InitializeSecurityContextW
    AcceptSecurityContext
    QueryContextAttributesW
    EncryptMessage
    DecryptMessage
    ApplyControlToken
    DeleteSecurityContext
    FreeCredentialsHandle
    FreeContextBuffer
DEF
cat > wintrust.def <<'DEF'
LIBRARY wintrust.dll
EXPORTS
    WinVerifyTrust
DEF
cat > xenora_fixture.def <<'DEF'
LIBRARY xenora_fixture.dll
EXPORTS
    XenoraAttachTlsPrivateKey
DEF
for dll in kernel32 crypt32 secur32 wintrust xenora_fixture; do
    link /lib "/def:$dll.def" /machine:x64 "/out:$dll.lib"
done
compile -c "$here/signed-target.c" -o target.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:unsigned-target.exe target.obj
arch -arm64 "$python" "$repo/fixtures/pki/generate.py" --sign unsigned-target.exe signed-target.exe
arch -arm64 "$python" "$here/vectors.py" "$repo/fixtures/pki"
compile -I "$scratch" -c "$here/witness.c" -o witness.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:witness.exe witness.obj kernel32.lib crypt32.lib secur32.lib wintrust.lib xenora_fixture.lib
for file in unsigned-target.exe signed-target.exe altered-target.exe witness.exe; do
    if "$check"; then cmp "$file" "$here/$file"; else install -m 0644 "$file" "$out/$file"; fi
done
