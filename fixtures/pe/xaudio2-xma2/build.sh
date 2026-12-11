#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$here/../../.." && pwd)
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
if [ -z "${CLANG:-}" ] && [ ! -x "$clang" ]; then
    clang=$(xcrun --find clang)
fi
linker=$(sh "$root/scripts/find-win64-linker.sh")
for tool in "$clang" "$linker"; do
    [ -x "$tool" ] && lipo "$tool" -verify_arch arm64 || {
        echo "Native ARM64 tool required: $tool" >&2
        exit 1
    }
done
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-xaudio2-xma2.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
python3 - "$root/crates/xaudio2/tests/xma_vectors" <<'PY'
import pathlib
import sys
source = pathlib.Path(sys.argv[1])
for name, filename in (("stereo.xma", "payload.inc"), ("surround.xma", "surround.inc")):
    payload = (source / name).read_bytes()
    pathlib.Path(filename).write_text(",".join(str(value) for value in payload) + "\n")
PY
printf 'LIBRARY kernel32.dll\nEXPORTS\n    ExitProcess\n    CreateEventA\n    SetEvent\n    WaitForSingleObject\n    CloseHandle\n    GetCurrentThreadId\n' > kernel32.def
printf 'LIBRARY xaudio2_9.dll\nEXPORTS\n    XAudio2Create\n' > xaudio2_9.def
link /lib /def:kernel32.def /machine:x64 /out:kernel32.lib
link /lib /def:xaudio2_9.def /machine:x64 /out:xaudio2_9.lib
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -I "$scratch" -c "$here/entry.c" -o entry.obj
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -c "$here/../xaudio2-fltused.c" -o support.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:xaudio2-xma2.exe entry.obj support.obj kernel32.lib xaudio2_9.lib
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -I "$scratch" -c "$here/scheduled.c" -o scheduled.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:xaudio2-xma2-scheduled.exe scheduled.obj support.obj kernel32.lib xaudio2_9.lib
for target in xaudio2-xma2.exe xaudio2-xma2-scheduled.exe; do
    if [ "${1:-}" = --check ]; then
        cmp "$target" "$here/$target"
    else
        install -m 0644 "$target" "$here/$target"
    fi
done
