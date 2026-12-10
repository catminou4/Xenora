#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Compile the original PE with native ARM64 Clang and LLD; no SDK required.
set -eu

case $# in
    0) check=false ;;
    1) [ "$1" = --check ] || exit 2; check=true ;;
    *) exit 2 ;;
esac
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$here/../.." && pwd)
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
if [ -z "${CLANG:-}" ] && [ ! -x "$clang" ]; then
    clang=$(command -v clang)
fi
linker=$(sh "$root/scripts/find-win64-linker.sh")
for tool in "$clang" "$linker"; do
    sh "$root/scripts/check-native-tool.sh" "$tool"
done
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-translated-shadow-multipass.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
DEF
# Derive the import names from the fixture declarations to keep this list in sync.
{
    echo 'LIBRARY xenora_graphics.dll'
    echo 'EXPORTS'
    sed -n 's/^IMPORT u32 \(Xenora[^ (]*\)(.*/    \1/p' "$here/guest-translated-shadow-multipass.c"
} > xenora_graphics.def
for module in kernel32 xenora_graphics; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
shader() {
    printf 'static const unsigned char %s[] = {\n' "$1"
    od -An -v -t x1 "$root/fixtures/rdna2/$2.bin" | awk '{ for(i=1;i<=NF;i++) printf("0x%s,",$i); print "" }'
    printf '};\n'
}
{
    shader varying_vs x9-varying-vs
    shader depth_ps x9-shadow-depth-ps
    shader height_vs x9-shadow-sampled-vs
    shader main_ps x9-shadow-main-ps
    shader constant_vs x9-constant-vs
    shader red_ps x9-constant-ps
    shader sample_ps x9-sample-ps
} > shadow-shaders.h
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -I. -c "$here/guest-translated-shadow-multipass.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:guest-translated-shadow-multipass.exe guest.obj kernel32.lib xenora_graphics.lib
if "$check"; then
    cmp guest-translated-shadow-multipass.exe "$here/guest-translated-shadow-multipass.exe"
else
    install -m 0644 guest-translated-shadow-multipass.exe "$here/guest-translated-shadow-multipass.exe"
fi
