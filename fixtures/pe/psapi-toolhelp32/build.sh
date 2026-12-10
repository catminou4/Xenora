#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the Toolhelp32/PSAPI witness and its auxiliary DLL with the native
# ARM64 Clang and LLD. `--check` rebuilds into a temporary directory and
# compares both committed images byte for byte.
set -eu

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
case $# in
    0) out=$here ;;
    1)
        if [ "$1" = --check ]; then
            check_dir=$(mktemp -d "${TMPDIR:-/tmp}/xenora-psapi-toolhelp32-check.XXXXXX")
            trap 'rm -rf "$check_dir"' EXIT
            sh "$here/build.sh" "$check_dir"
            for name in psapi-toolhelp32.exe xenora_tpaux.dll; do
                cmp "$here/$name" "$check_dir/$name"
            done
            exit 0
        fi
        out=$1
        ;;
    *)
        echo "usage: $0 [OUTPUT_DIRECTORY | --check]" >&2
        exit 2
        ;;
esac

mkdir -p "$out"
out=$(CDPATH= cd -- "$out" && pwd)
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
linker=$(sh "$here/../../../scripts/find-win64-linker.sh")
test "$(uname -m)" = arm64
for tool in "$clang" "$linker"; do
    sh "$here/../../../scripts/check-native-tool.sh" "$tool"
done

compile() {
    arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -std=c17 -O1 -Wall -Wextra -Werror \
        -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
        -mno-stack-arg-probe "$@"
}
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}

scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-psapi-toolhelp32.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"

cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    CreateToolhelp32Snapshot
    Process32First
    Process32FirstW
    Process32Next
    Process32NextW
    Thread32First
    Thread32Next
    Module32First
    Module32FirstW
    Module32Next
    Module32NextW
    Heap32First
    Heap32ListFirst
    Heap32ListNext
    Heap32Next
    Toolhelp32ReadProcessMemory
    K32EnumProcesses
    K32EnumProcessModules
    K32GetModuleInformation
    K32GetProcessMemoryInfo
    GetCurrentProcess
    GetCurrentProcessId
    OpenProcess
    GetCurrentThreadId
    GetProcessHeap
    HeapAlloc
    HeapCreate
    HeapDestroy
    HeapFree
    VirtualAlloc
    VirtualFree
    CreateFileW
    CreateFileMappingW
    MapViewOfFile
    UnmapViewOfFile
    WriteFile
    DeleteFileW
    LoadLibraryW
    FreeLibrary
    GetProcAddress
    GetModuleHandleW
    CreateThread
    ResumeThread
    WaitForSingleObject
    CloseHandle
    GetLastError
    ExitProcess
DEF
cat > psapi.def <<'DEF'
LIBRARY psapi.dll
EXPORTS
    EmptyWorkingSet
    EnumDeviceDrivers
    EnumPageFilesA
    EnumProcessModules
    EnumProcessModulesEx
    EnumProcesses
    GetDeviceDriverBaseNameA
    GetMappedFileNameA
    GetMappedFileNameW
    GetModuleBaseNameA
    GetModuleBaseNameW
    GetModuleFileNameExA
    GetModuleFileNameExW
    GetModuleInformation
    GetPerformanceInfo
    GetProcessImageFileNameA
    GetProcessImageFileNameW
    GetProcessMemoryInfo
    QueryWorkingSet
    QueryWorkingSetEx
DEF
link /lib /def:kernel32.def /machine:x64 /out:kernel32.lib
link /lib /def:psapi.def /machine:x64 /out:psapi.lib

compile -c "$here/witness.c" -o witness.obj
compile -c "$here/auxiliary.c" -o auxiliary.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    "/out:$out/psapi-toolhelp32.exe" witness.obj kernel32.lib psapi.lib
link /dll /noimplib /entry:DllMain /nodefaultlib /timestamp:0 /machine:x64 \
    "/out:$out/xenora_tpaux.dll" auxiliary.obj
for name in psapi-toolhelp32.exe xenora_tpaux.dll; do
    chmod 644 "$out/$name"
done
