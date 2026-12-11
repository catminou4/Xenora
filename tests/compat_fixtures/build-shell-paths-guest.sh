#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out=${1:-"$here/../../artifacts/shell-paths-guest"}
mkdir -p "$out"
out=$(CDPATH= cd -- "$out" && pwd)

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
        rust-lld) "$linker" -flavor link "$@" ;;
        *) "$linker" "$@" ;;
    esac
}

temp=$(mktemp -d "${TMPDIR:-/tmp}/xenora-shell-paths.XXXXXX")
trap 'rm -rf "$temp"' EXIT
cd "$temp"
cat > shlwapi.def <<'DEF'
LIBRARY shlwapi.dll
EXPORTS
    PathCombineW
    PathCanonicalizeW
    PathFindExtensionW
    PathRenameExtensionW
    PathFileExistsW
    PathIsDirectoryW
    StrCmpICW
    StrStrIW
    StrToInt64ExW
DEF
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    GetLastError
    CreateFileW
    CloseHandle
    LocalFree
    PathCchCombineEx
DEF
cat > shell32.def <<'DEF'
LIBRARY shell32.dll
EXPORTS
    CommandLineToArgvW
    SHGetKnownFolderPath
    SHGetFolderPathW
    SHCreateDirectoryExW
DEF
cat > combase.def <<'DEF'
LIBRARY combase.dll
EXPORTS
    CoTaskMemFree
DEF
for library in shlwapi kernel32 shell32 combase; do
    link /lib "/def:$library.def" /machine:x64 "/out:$library.lib"
done
"$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector \
    -c "$here/shell_paths.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    "/out:$out/shell-paths-guest.exe" guest.obj \
    shlwapi.lib kernel32.lib shell32.lib combase.lib
