#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out=${1:?usage: build.sh OUTPUT_DIRECTORY or --check}
if [ "$out" = --check ]; then
    check_dir=$(mktemp -d "${TMPDIR:-/tmp}/xenora-peb-ntdll-check.XXXXXX")
    trap 'rm -rf "$check_dir"' EXIT
    sh "$here/build.sh" "$check_dir"
    for name in peb-ntdll.exe xenora_peb_static.dll xenora_peb_dynamic.dll peb-child.exe; do
        cmp "$here/$name" "$check_dir/$name"
    done
    exit 0
fi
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
        -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize "$@"
}
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}
scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-peb-ntdll.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    GetCurrentProcessId
    GetCurrentThreadId
    GetProcessHeap
    HeapCreate
    HeapDestroy
    CreateFileW
    WriteFile
    CreateFileMappingW
    MapViewOfFile
    UnmapViewOfFile
    DeleteFileW
    GetCommandLineW
    GetModuleFileNameW
    GetModuleHandleW
    GetProcAddress
    IsDebuggerPresent
    CheckRemoteDebuggerPresent
    DisableThreadLibraryCalls
    CreateDirectoryW
    SetCurrentDirectoryW
    GetCurrentDirectoryW
    GetStdHandle
    SetStdHandle
    SetEnvironmentVariableA
    GetEnvironmentVariableA
    CreateThread
    WaitForSingleObject
    CloseHandle
    LoadLibraryW
    FreeLibrary
    GetLastError
    SetLastError
    CreateProcessW
    GetExitCodeProcess
    Sleep
    GetCurrentDirectoryA
    SetCurrentDirectoryA
DEF
cat > ntdll.def <<'DEF'
LIBRARY ntdll.dll
EXPORTS
    NtQueryInformationProcess
    NtSetInformationProcess
    NtQueryInformationThread
    NtQuerySystemInformation
    NtQueryVirtualMemory
    NtAllocateVirtualMemory
    NtProtectVirtualMemory
    NtFreeVirtualMemory
    RtlGetVersion
    RtlVerifyVersionInfo
    RtlPcToFileHeader
    RtlNtStatusToDosError
    RtlInitUnicodeString
    RtlInitAnsiString
    RtlCreateUnicodeString
    RtlFreeUnicodeString
    RtlCompareUnicodeString
    RtlEqualUnicodeString
    RtlUnicodeStringToAnsiString
    RtlFreeAnsiString
    LdrLoadDll
    LdrUnloadDll
    LdrGetDllHandle
    LdrGetProcedureAddress
    LdrAddRefDll
DEF
link /lib /def:kernel32.def /machine:x64 /out:kernel32.lib
link /lib /def:ntdll.def /machine:x64 /out:ntdll.lib
cat > ucrtbase.def <<'DEF'
LIBRARY ucrtbase.dll
EXPORTS
    _beginthreadex
DEF
link /lib /def:ucrtbase.def /machine:x64 /out:ucrtbase.lib
compile -c "$here/static.c" -o static.obj
compile -c "$here/dynamic.c" -o dynamic.obj
compile -c "$here/entry.c" -o entry.obj
compile -c "$here/child.c" -o child.obj
link /dll /entry:DllMain /nodefaultlib /timestamp:0 /machine:x64 /base:0x150100000 /implib:static.lib "/out:$out/xenora_peb_static.dll" static.obj kernel32.lib
link /dll /entry:DllMain /nodefaultlib /timestamp:0 /machine:x64 /base:0x150200000 /include:_tls_used "/out:$out/xenora_peb_dynamic.dll" dynamic.obj kernel32.lib static.lib ntdll.lib
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 /base:0x150000000 "/out:$out/peb-ntdll.exe" entry.obj static.lib kernel32.lib ntdll.lib ucrtbase.lib
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 /base:0x150000000 "/out:$out/peb-child.exe" child.obj kernel32.lib ntdll.lib
for name in peb-ntdll.exe xenora_peb_static.dll xenora_peb_dynamic.dll peb-child.exe; do
    chmod 644 "$out/$name"
done
