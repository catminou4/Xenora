#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the original freestanding Win64 dialog-manager guest using native
# ARM64 tools.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
mkdir -p "$1"
out=$(CDPATH= cd -- "$1" && pwd)

clang=${CLANG:-$(xcrun --find clang)}
linker=$(sh "$here/../../scripts/find-win64-linker.sh")
for tool in "$clang" "$linker"; do
    case "$(file -bL "$tool")" in
        *arm64*) ;;
        *) echo "Expected a native ARM64 tool: $tool" >&2; exit 1 ;;
    esac
    lipo "$tool" -verify_arch arm64
done

link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}

scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-dialog-manager.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"

cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
DEF
cat > user32.def <<'DEF'
LIBRARY user32.dll
EXPORTS
    RegisterClassExA
    UnregisterClassA
    CreateDialogIndirectParamA
    CreateDialogIndirectParamW
    IsDialogMessageA
    IsDialogMessageW
    SendMessageA
    SendMessageW
    PostMessageA
    PostMessageW
    GetMessageA
    GetMessageW
    PeekMessageA
    EndDialog
    GetDlgItem
    GetWindow
    SetFocus
    GetFocus
    SetKeyboardState
    IsWindow
DEF
for module in kernel32 user32; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done

arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c11 -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/user32_dialog_manager.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    "/out:$out/user32-dialog-manager.exe" guest.obj kernel32.lib user32.lib
