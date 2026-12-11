#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Compile the original x86-64 guest using native ARM64 host tools.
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
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-cng-guest.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
PYTHONDONTWRITEBYTECODE=1 arch -arm64 "$python" "$repo/crates/cng/tests/oracle.py" --check
arch -arm64 "$python" - "$here" <<'PY'
from pathlib import Path
import sys
here = Path(sys.argv[1])
with open("data.h", "w") as out:
    for name in ["fixture-p256.p12", "fixture-p256.der", "fixture-rsa.p12"]:
        data = (here / name).read_bytes()
        identifier = name.replace("-", "_").replace(".", "_")
        out.write(f"static const byte {identifier}[] = {{\n")
        for offset in range(0, len(data), 16):
            out.write("    " + ", ".join(f"0x{x:02x}" for x in data[offset:offset+16]) + ",\n")
        out.write("};\n")
PY
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    GetLastError
DEF
cat > bcrypt.def <<'DEF'
LIBRARY bcrypt.dll
EXPORTS
    BCryptOpenAlgorithmProvider
    BCryptCloseAlgorithmProvider
    BCryptGenerateKeyPair
    BCryptFinalizeKeyPair
    BCryptDestroyKey
    BCryptSetProperty
    BCryptSignHash
    BCryptVerifySignature
    BCryptExportKey
    BCryptImportKeyPair
    BCryptEncrypt
    BCryptDecrypt
    BCryptSecretAgreement
    BCryptDestroySecret
    BCryptDeriveKey
DEF
cat > ncrypt.def <<'DEF'
LIBRARY ncrypt.dll
EXPORTS
    NCryptOpenStorageProvider
    NCryptIsAlgSupported
    NCryptIsKeyHandle
    NCryptEnumAlgorithms
    NCryptEnumStorageProviders
    NCryptFreeBuffer
    NCryptCreatePersistedKey
    NCryptOpenKey
    NCryptFinalizeKey
    NCryptDeleteKey
    NCryptFreeObject
    NCryptSetProperty
    NCryptGetProperty
    NCryptSignHash
    NCryptVerifySignature
    NCryptImportKey
    NCryptExportKey
    NCryptEnumKeys
    NCryptTranslateHandle
    NCryptEncrypt
    NCryptDecrypt
    NCryptSecretAgreement
    NCryptDeriveKey
DEF
cat > crypt32.def <<'DEF'
LIBRARY crypt32.dll
EXPORTS
    PFXIsPFXBlob
    PFXVerifyPassword
    PFXImportCertStore
    PFXExportCertStoreEx
    PFXExportCertStore
    CertEnumCertificatesInStore
    CertFreeCertificateContext
    CertOpenStore
    CertCloseStore
    CertAddEncodedCertificateToStore
    CryptAcquireCertificatePrivateKey
    CryptFindCertificateKeyProvInfo
    CryptImportPublicKeyInfoEx2
    CryptExportPublicKeyInfoFromBCryptKeyHandle
    CryptSignMessage
    CryptVerifyMessageSignature
    CryptEncryptMessage
    CryptDecryptMessage
DEF
cat > xenora_cng_fixture.def <<'DEF'
LIBRARY xenora_cng_fixture.dll
EXPORTS
    FixtureStage
    FixtureSaveSignature
    FixtureLoadSignature
    FixtureOldHandle
DEF
for dll in kernel32 bcrypt ncrypt crypt32 xenora_cng_fixture; do
    link /lib "/def:$dll.def" /machine:x64 "/out:$dll.lib"
done
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c11 -O1 \
    -Wall -Wextra -Werror -ffreestanding -fno-builtin -fno-stack-protector \
    -fno-vectorize -fno-slp-vectorize -mno-sse -mno-sse2 -I "$scratch" \
    -c "$here/cng_ncrypt_pfx.c" -o witness.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:cng_ncrypt_pfx.exe witness.obj kernel32.lib bcrypt.lib ncrypt.lib crypt32.lib xenora_cng_fixture.lib
if "$check"; then cmp cng_ncrypt_pfx.exe "$here/cng_ncrypt_pfx.exe"; else install -m 0644 cng_ncrypt_pfx.exe "$out/cng_ncrypt_pfx.exe"; fi
