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
python=$(command -v python3)
sh "$root/scripts/check-native-tool.sh" "$python"
if "$check"; then
    arch -arm64 "$python" "$here/generate.py" --check
else
    arch -arm64 "$python" "$here/generate.py"
fi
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
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-d3d9-scene.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
cat >kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
DEF
cat >user32.def <<'DEF'
LIBRARY user32.dll
EXPORTS
    RegisterClassExW
    CreateWindowExW
    DefWindowProcW
    DestroyWindow
DEF
cat >d3d9.def <<'DEF'
LIBRARY d3d9.dll
EXPORTS
    Direct3DCreate9
    Direct3DCreate9Ex
    D3DPERF_BeginEvent
    D3DPERF_EndEvent
    D3DPERF_SetMarker
    D3DPERF_GetStatus
    D3DPERF_SetOptions
DEF
cat >dxva2.def <<'DEF'
LIBRARY dxva2.dll
EXPORTS
    DXVA2CreateDirect3DDeviceManager9
DEF
for module in kernel32 user32 d3d9 dxva2; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
arch -arm64 "$python" - "$here" >shaders.h <<'PY'
import pathlib,struct,sys
directory=pathlib.Path(sys.argv[1])
for stage in ("vertex", "pixel"):
    data=(directory/(stage+".sm3")).read_bytes()
    words=struct.unpack("<"+"I"*(len(data)//4),data)
    print(f"static const unsigned int {stage}_shader[] = {{")
    print(",".join(f"0x{word:08x}u" for word in words))
    print("};")
PY
arch -arm64 "$compiler" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -I. -c "$here/witness.c" -o witness.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:witness.exe witness.obj kernel32.lib user32.lib d3d9.lib dxva2.lib
if "$check"; then cmp witness.exe "$here/witness.exe"; else install -m 0644 witness.exe "$here/witness.exe"; fi
