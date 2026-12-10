#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
if [ -z "${CLANG:-}" ] && [ ! -x "$clang" ]; then
    clang=$(xcrun --find clang)
fi
linker=$(sh "$here/../../../scripts/find-win64-linker.sh")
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
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-dsound-winmm.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
printf 'LIBRARY kernel32.dll\nEXPORTS\n    ExitProcess\n    CreateEventW\n    SetEvent\n    WaitForSingleObject\n    CloseHandle\n' > kernel32.def
printf 'LIBRARY dsound.dll\nEXPORTS\n    DirectSoundEnumerateW\n    DirectSoundCreate8\n    DirectSoundCaptureCreate8\n' > dsound.def
printf 'LIBRARY winmm.dll\nEXPORTS\n    mmioOpenW\n    mmioClose\n    mmioDescend\n    mmioAscend\n    mmioRead\n    waveOutGetNumDevs\n    waveOutOpen\n    waveOutClose\n    waveOutPrepareHeader\n    waveOutUnprepareHeader\n    waveOutWrite\n    waveOutGetPosition\n    waveInGetNumDevs\n    waveInOpen\n    waveInClose\n    waveInPrepareHeader\n    waveInUnprepareHeader\n    waveInAddBuffer\n    waveInStart\n    waveInStop\n' > winmm.def
for module in kernel32 dsound winmm; do
    link /lib /def:$module.def /machine:x64 /out:$module.lib
done
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize -c "$here/entry.c" -o guest.obj
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror -ffreestanding -fno-builtin -c "$here/../xaudio2-fltused.c" -o support.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 /out:dsound-winmm-audio.exe guest.obj support.obj kernel32.lib dsound.lib winmm.lib
if [ "${1:-}" = --check ]; then
    cmp dsound-winmm-audio.exe "$here/dsound-winmm-audio.exe"
else
    install -m 0644 dsound-winmm-audio.exe "$here/dsound-winmm-audio.exe"
fi
