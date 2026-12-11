#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the original multi-process IPC fixture with native clang/LLD. No Windows SDK is
# needed: the import libraries come from the documented export names alone.
set -eu

usage() {
    echo "usage: $0 [--check]" >&2
    exit 2
}

case $# in
    0) check=false ;;
    1) [ "$1" = --check ] || usage; check=true ;;
    *) usage ;;
esac

here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
native_check_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
native_check=$native_check_dir/../../scripts/check-native-tool.sh
if [ ! -f "$native_check" ]; then
    native_check=$native_check_dir/../../../scripts/check-native-tool.sh
fi
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
if [ -z "${CLANG:-}" ] && [ ! -x "$clang" ]; then
    clang=$(command -v clang)
fi
linker=$(sh "$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)/../../../scripts/find-win64-linker.sh")
for tool in "$clang" "$linker"; do
    sh "$native_check" "$tool"
done
link() {
    case "${linker##*/}" in
        rust-lld) arch -arm64 "$linker" -flavor link "$@" ;;
        *) arch -arm64 "$linker" "$@" ;;
    esac
}

scratch=$(mktemp -d "${TMPDIR:-/tmp}/xenora-multiprocess-ipc.XXXXXX")
trap 'rm -rf "$scratch"' EXIT
cd "$scratch"

cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    ExitProcess
    GetLastError
    GetCommandLineW
    GetCurrentProcessId
    GetCurrentProcess
    VirtualAlloc
    VirtualFree
    GetStdHandle
    CloseHandle
    CreateProcessW
    GetExitCodeProcess
    TerminateProcess
    CreateFileMappingW
    OpenFileMappingW
    MapViewOfFile
    UnmapViewOfFile
    CreateEventW
    OpenEventW
    SetEvent
    CreateMutexW
    OpenMutexW
    ReleaseMutex
    CreateSemaphoreW
    OpenSemaphoreW
    ReleaseSemaphore
    WaitForSingleObject
    CreatePipe
    CreateNamedPipeW
    ConnectNamedPipe
    DisconnectNamedPipe
    WaitNamedPipeW
    SetNamedPipeHandleState
    PeekNamedPipe
    CreateFileW
    ReadFile
    WriteFile
    CreateJobObjectW
    OpenJobObjectW
    AssignProcessToJobObject
    IsProcessInJob
    SetInformationJobObject
    QueryInformationJobObject
    TerminateJobObject
DEF
link /lib /def:kernel32.def /machine:x64 /out:kernel32.lib
cat > crt.def <<'DEF'
LIBRARY ucrtbase.dll
EXPORTS
    _open_osfhandle
    _write
    _read
    _pipe
    _dup
    _dup2
    _spawnve
    _cwait
    _close
    _errno
    _fdopen
    fwrite
    fclose
DEF
link /lib /def:crt.def /machine:x64 /out:crt.lib

arch -arm64 "$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/entry.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:multiprocess-ipc.exe guest.obj kernel32.lib crt.lib

if "$check"; then
    cmp multiprocess-ipc.exe "$here/multiprocess-ipc.exe"
else
    install -m 0644 multiprocess-ipc.exe "$here/multiprocess-ipc.exe"
fi
