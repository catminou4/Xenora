#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the original advapi32 registry witness with native ARM64 LLVM.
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

scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-advapi-registry.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"

cat > advapi32.def <<'DEF'
LIBRARY advapi32.dll
EXPORTS
    RegOpenKeyA
    RegOpenKeyW
    RegOpenKeyExA
    RegOpenKeyExW
    RegCreateKeyExA
    RegCreateKeyExW
    RegSetValueExA
    RegSetValueExW
    RegSetKeyValueA
    RegSetKeyValueW
    RegQueryValueExA
    RegQueryValueExW
    RegGetValueA
    RegGetValueW
    RegEnumValueA
    RegEnumValueW
    RegEnumKeyExW
    RegQueryInfoKeyA
    RegQueryInfoKeyW
    RegDeleteValueA
    RegDeleteValueW
    RegDeleteKeyA
    RegDeleteKeyW
    RegDeleteKeyExA
    RegDeleteKeyExW
    RegDeleteTreeA
    RegDeleteTreeW
    RegFlushKey
    RegCloseKey
DEF
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    GetLastError
    SetEnvironmentVariableW
    ExpandEnvironmentStringsW
DEF
for module in advapi32 kernel32; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done

arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/entry.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /base:0x150000000 /out:advapi-registry.exe guest.obj advapi32.lib kernel32.lib

if "$check"; then
    cmp advapi-registry.exe "$dest/advapi-registry.exe"
else
    mkdir -p "$dest"
    install -m 0644 advapi-registry.exe "$dest/advapi-registry.exe"
fi
