#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
# Build the original Win32 threadpool environment/callback witness.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
out=${1:-"$here/threadpool_full.exe"}
case "$out" in
    /*) ;;
    *) out="$PWD/$out" ;;
esac
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
linker=$(sh "$here/../../../scripts/find-win64-linker.sh")
for tool in "$clang" "$linker"; do
    case "$(file -bL "$tool")" in
        *arm64*) ;;
        *) echo "Expected a native ARM64 tool: $tool" >&2; exit 1 ;;
    esac
done
link() {
    case "${linker##*/}" in
        rust-lld) "$linker" -flavor link "$@" ;;
        *) "$linker" "$@" ;;
    esac
}
temp=$(mktemp -d "${TMPDIR:-/tmp}/xenora-tpfull.XXXXXX")
trap 'rm -rf "$temp"' EXIT
cd "$temp"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    CreateThreadpool
    CloseThreadpool
    SetThreadpoolThreadMaximum
    SetThreadpoolThreadMinimum
    CreateThreadpoolCleanupGroup
    CloseThreadpoolCleanupGroup
    CloseThreadpoolCleanupGroupMembers
    TrySubmitThreadpoolCallback
    CreateThreadpoolWork
    SubmitThreadpoolWork
    WaitForThreadpoolWorkCallbacks
    CloseThreadpoolWork
    CreateThreadpoolTimer
    IsThreadpoolTimerSet
    SetThreadpoolTimerEx
    CloseThreadpoolTimer
    CreateThreadpoolWait
    SetThreadpoolWaitEx
    CloseThreadpoolWait
    CallbackMayRunLong
    DisassociateCurrentThreadFromCallback
    SetEventWhenCallbackReturns
    ReleaseMutexWhenCallbackReturns
    ReleaseSemaphoreWhenCallbackReturns
    LeaveCriticalSectionWhenCallbackReturns
    FreeLibraryWhenCallbackReturns
    CreateEventA
    SetEvent
    CreateMutexA
    CreateSemaphoreA
    InitializeCriticalSection
    EnterCriticalSection
    LeaveCriticalSection
    DeleteCriticalSection
    WaitForSingleObject
    CreateThread
    Sleep
    LoadLibraryA
    FreeLibrary
    GetModuleHandleA
    CloseHandle
    GetLastError
    SetLastError
    ExitProcess
DEF
link /lib /def:kernel32.def /machine:x64 /out:kernel32.lib
"$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/threadpool_full.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    "/out:$out" guest.obj kernel32.lib
case "$out" in
    */threadpool_full.exe) dll_out="${out%threadpool_full.exe}xenora_tpunload.dll" ;;
    *) dll_out="$out.tpunload.dll" ;;
esac
"$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/tpunload.c" -o tpunload.obj
link /entry:dll_entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 /dll \
    "/out:$dll_out" tpunload.obj
