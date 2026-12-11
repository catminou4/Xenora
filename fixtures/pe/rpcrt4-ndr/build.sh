#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
check=false
case $# in
    0) ;;
    1) [ "$1" = --check ] || exit 2; check=true ;;
    *) exit 2 ;;
esac
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$here/../../.." && pwd)
compiler=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
if [ ! -x "$compiler" ]; then compiler=$(command -v clang); fi
linker=$(sh "$root/scripts/find-win64-linker.sh")
for tool in "$compiler" "$linker"; do
    sh "$root/scripts/check-native-tool.sh" "$tool"
done
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-rpcrt4-ndr.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
DEF
cat > ucrtbase.def <<'DEF'
LIBRARY ucrtbase.dll
EXPORTS
    __C_specific_handler
DEF
cat > rpcrt4.def <<'DEF'
LIBRARY rpcrt4.dll
EXPORTS
    MesEncodeIncrementalHandleCreate
    MesDecodeIncrementalHandleCreate
    MesIncrementalHandleReset
    MesEncodeFixedBufferHandleCreate
    MesEncodeDynBufferHandleCreate
    MesDecodeBufferHandleCreate
    MesBufferHandleReset
    MesHandleFree
    MesInqProcEncodingId
    NdrMesSimpleTypeAlignSize
    NdrMesSimpleTypeEncode
    NdrMesSimpleTypeDecode
    NdrMesTypeAlignSize2
    NdrMesTypeEncode2
    NdrMesTypeDecode2
    NdrMesTypeAlignSize3
    NdrMesTypeEncode3
    NdrMesTypeDecode3
    NdrMesProcEncodeDecode2
    NdrMesProcEncodeDecode3
    RpcServerUseProtseqEpW
    RpcServerRegisterIf2
    RpcServerListen
    RpcServerUnregisterIf
    RpcMgmtStopServerListening
    RpcStringBindingComposeW
    RpcStringFreeW
    RpcBindingFromStringBindingW
    RpcBindingFree
    RpcEpRegisterW
    RpcEpUnregister
    RpcEpResolveBinding
    NdrClientCall2
    NdrClientCall3
    NdrServerCall2
    NdrServerCallNdr64
    NDRCContextBinding
    NDRCContextMarshall
    NDRCContextUnmarshall
    RpcRaiseException
    RpcExceptionFilter
DEF
for module in kernel32 ucrtbase rpcrt4; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
arch -arm64 "$compiler" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -fasync-exceptions -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -I"$here" -c "$here/witness.c" -o witness.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /base:0x150000000 /out:witness.exe witness.obj kernel32.lib ucrtbase.lib rpcrt4.lib
if "$check"; then cmp witness.exe "$here/witness.exe"; else install -m 0644 witness.exe "$here/witness.exe"; fi
