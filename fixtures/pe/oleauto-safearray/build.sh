#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Build the original SAFEARRAY and VT_ARRAY ownership witness for
# oleaut32.dll. Native ARM64 clang cross-compiles it to PE32+ x86-64.
#
#   sh fixtures/pe/oleauto-safearray/build.sh                 # refresh the image
#   sh fixtures/pe/oleauto-safearray/build.sh --check         # rebuild and compare
#   sh fixtures/pe/oleauto-safearray/build.sh OUTPUT_DIRECTORY
#
# Host tools are verified with file, lipo and otool before use. The emitted
# executable is a guest input; it never runs on the host.
set -eu

case $# in
    0) mode=install ;;
    1)
        if [ "$1" = --check ]; then
            mode=check
        else
            mode=directory
            out=$1
        fi
        ;;
    *)
        echo "usage: $0 [--check | OUTPUT_DIRECTORY]" >&2
        exit 2
        ;;
esac

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
clang=${CLANG:-$(xcrun --find clang)}
linker=$(sh "$here/../../../scripts/find-win64-linker.sh")
name=oleauto-safearray

test "$(uname -m)" = arm64
for tool in "$clang" "$linker"; do
    file -L "$tool"
    lipo -archs "$tool"
    lipo "$tool" -verify_arch arm64
    otool -L "$tool"
done

link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}

scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-oleauto-safearray.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"

cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
DEF

cat > oleaut32.def <<'DEF'
LIBRARY oleaut32.dll
EXPORTS
    SysAllocString
    SysFreeString
    SysStringLen
    VariantInit
    VariantClear
    VariantCopy
    SafeArrayCreate
    SafeArrayCreateVector
    SafeArrayDestroy
    SafeArrayGetDim
    SafeArrayGetElemsize
    SafeArrayGetVartype
    SafeArrayGetLBound
    SafeArrayGetUBound
    SafeArrayPtrOfIndex
    SafeArrayGetElement
    SafeArrayPutElement
    SafeArrayAccessData
    SafeArrayUnaccessData
    SafeArrayCopy
    SafeArrayCopyData
    SafeArrayRedim
DEF

for library in kernel32 oleaut32; do
    link /lib /machine:x64 "/def:$library.def" "/out:$library.lib"
done

arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c++20 -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-exceptions -fno-rtti -fno-stack-protector \
    -fno-vectorize -fno-slp-vectorize -mno-stack-arg-probe \
    -c "$here/main.cpp" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    "/out:$name.exe" guest.obj kernel32.lib oleaut32.lib

case $mode in
    check)
        cmp "$name.exe" "$here/$name.exe"
        ;;
    install)
        install -m 0644 "$name.exe" "$here/$name.exe"
        ;;
    directory)
        mkdir -p "$out"
        out=$(CDPATH= cd -- "$out" && pwd)
        install -m 0644 "$name.exe" "$out/$name.exe"
        ;;
esac
