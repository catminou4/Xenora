#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the original synthetic advapi32 security witness with native ARM64 LLVM.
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

scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-advapi-security-sddl.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"

cat > advapi32.def <<'DEF'
LIBRARY advapi32.dll
EXPORTS
    ConvertStringSecurityDescriptorToSecurityDescriptorW
    ConvertSecurityDescriptorToStringSecurityDescriptorW
    GetSecurityDescriptorOwner
    GetSecurityDescriptorDacl
    GetSecurityDescriptorSacl
    GetSecurityDescriptorLength
    InitializeSecurityDescriptor
    AllocateAndInitializeSid
    FreeSid
    InitializeAcl
    AddAccessDeniedAceEx
    AddAccessAllowedAceEx
    AddMandatoryAce
    SetSecurityDescriptorDacl
    SetSecurityDescriptorSacl
    MakeSelfRelativeSD
    MakeAbsoluteSD
    OpenProcessToken
    GetTokenInformation
    LookupPrivilegeValueW
    AdjustTokenPrivileges
    CreateRestrictedToken
    IsTokenRestricted
    DuplicateTokenEx
    OpenThreadToken
    SetThreadToken
    ImpersonateLoggedOnUser
    RevertToSelf
    AccessCheck
    GetLengthSid
    EqualSid
    IsValidSid
    GetAce
    ConvertStringSidToSidW
    SetTokenInformation
    SetNamedSecurityInfoW
    GetNamedSecurityInfoW
    GetSecurityInfo
    RegCreateKeyExW
    RegCloseKey
DEF
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    GetLastError
    GetCurrentProcess
    GetCurrentThread
    LocalFree
    CloseHandle
    CreateThread
    WaitForSingleObject
    GetExitCodeThread
    CreateFileW
DEF
for module in advapi32 kernel32; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done

arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/entry.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /base:0x150000000 /out:advapi-security-sddl.exe guest.obj advapi32.lib kernel32.lib

if "$check"; then
    cmp advapi-security-sddl.exe "$dest/advapi-security-sddl.exe"
else
    mkdir -p "$dest"
    install -m 0644 advapi-security-sddl.exe "$dest/advapi-security-sddl.exe"
fi
