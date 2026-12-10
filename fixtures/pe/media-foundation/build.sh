#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=${XENORA_FIXTURE_ROOT:-$(CDPATH= cd -- "$here/../../.." && pwd)}
if [ "${1:-}" = --check ]; then
    check_dir=$(mktemp -d "${TMPDIR:-/tmp}/xenora-mf-check.XXXXXX")
    trap 'rm -rf "$check_dir"' EXIT
    sh "$here/build.sh" "$check_dir"
    for guest in playback released shutdown package; do cmp "$check_dir/$guest.exe" "$here/$guest.exe"; done
    exit 0
fi
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
if [ ! -x "$clang" ] && [ -z "${CLANG:-}" ]; then clang=$(xcrun --find clang); fi
linker=$(sh "$root/scripts/find-win64-linker.sh")
for tool in "$clang" "$linker"; do sh "$root/scripts/check-native-tool.sh" "$tool"; done
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}
destination=${1:-"$here"}
out=$(mkdir -p "$destination" && CDPATH= cd -- "$destination" && pwd)
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-mf.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
{
    printf 'static const unsigned char media_fixture[] = {\n'
    od -An -v -t x1 "$root/fixtures/media/echo-h264-aac.mp4" | awk '{ for(i=1;i<=NF;i++) printf("0x%s,",$i); print "" }'
    printf '};\n'
} > media-fixture.h
for module in kernel32 ole32 mfplat mfreadwrite user32 dxgi xenora_graphics; do
    {
        printf 'LIBRARY %s.dll\nEXPORTS\n' "$module"
        case $module in
            kernel32) printf '    %s\n' ExitProcess Sleep CreateFileW WriteFile CloseHandle ;;
            ole32) printf '    %s\n' CoInitializeEx CoUninitialize CoCreateInstance ;;
            mfplat) printf '    %s\n' MFStartup MFShutdown MFCreateMediaType MFCreateMemoryBuffer MFCreateAlignedMemoryBuffer MFCreateSample MFCreateFile ;;
            mfreadwrite) printf '    %s\n' MFCreateSourceReaderFromURL MFCreateSourceReaderFromByteStream ;;
            user32) printf '    %s\n' RegisterClassExW CreateWindowExW DefWindowProcW DestroyWindow ;;
            dxgi) printf '    %s\n' CreateDXGIFactory2 ;;
            xenora_graphics) sed -n 's/^IMPORT UINT \(Xenora[^ (]*\)(.*/    \1/p' "$here/entry.c" ;;
        esac
    } > "$module.def"
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror -ffreestanding -fno-builtin -c "$root/fixtures/pe/xaudio2-fltused.c" -o support.obj
for pair in playback:0 released:1 shutdown:2 package:3; do
    name=${pair%:*}
    scenario=${pair#*:}
    arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -DNEGATIVE_CASE="$scenario" -std=c17 -O1 -Wall -Wextra -Werror -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize -I. -c "$here/entry.c" -o guest.obj
    link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 "/out:$name.exe" guest.obj support.obj kernel32.lib ole32.lib mfplat.lib mfreadwrite.lib user32.lib dxgi.lib xenora_graphics.lib
    install -m 0644 "$name.exe" "$out/$name.exe"
done
