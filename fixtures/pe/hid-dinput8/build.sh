#!/bin/sh
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
mode=${1:-}
case "$mode" in
    ""|--check) ;;
    *) echo "Usage: $0 [--check]" >&2; exit 2 ;;
esac
clang=${CLANG:-/opt/homebrew/opt/llvm/bin/clang}
linker=$(sh "$here/../../../scripts/find-win64-linker.sh")
for tool in "$clang" "$linker"; do
    case "$(file -bL "$tool")" in
        *arm64*) ;;
        *) echo "Expected a native ARM64 tool: $tool" >&2; exit 1 ;;
    esac
    case " $(lipo -archs "$tool") " in
        *" arm64 "*) ;;
        *) echo "Missing ARM64 slice: $tool" >&2; exit 1 ;;
    esac
done
link() {
    case "${linker##*/}" in
        rust-lld) "$linker" -flavor link "$@" ;;
        *) "$linker" "$@" ;;
    esac
}
temp=$(mktemp -d "${TMPDIR:-/tmp}/xenora-hid-dinput8.XXXXXX")
trap 'rm -rf "$temp"' EXIT
cd "$temp"
cat > kernel32.def <<'DEF'
LIBRARY kernel32.dll
EXPORTS
    CreateFileW
    CreateFileA
    ReadFile
    WriteFile
    DeviceIoControl
    CloseHandle
    CreateEventW
    WaitForSingleObject
    GetLastError
    GetModuleHandleW
    ExitProcess
DEF
cat > setupapi.def <<'DEF'
LIBRARY setupapi.dll
EXPORTS
    SetupDiGetClassDevsW
    SetupDiGetClassDevsA
    SetupDiEnumDeviceInterfaces
    SetupDiGetDeviceInterfaceDetailW
    SetupDiGetDeviceInterfaceDetailA
    SetupDiGetDeviceRegistryPropertyW
    SetupDiGetDeviceRegistryPropertyA
    SetupDiEnumDeviceInfo
    SetupDiDestroyDeviceInfoList
DEF
cat > hid.def <<'DEF'
LIBRARY hid.dll
EXPORTS
    HidD_GetHidGuid
    HidD_GetAttributes
    HidD_GetProductString
    HidD_GetManufacturerString
    HidD_GetSerialNumberString
    HidD_GetPreparsedData
    HidD_FreePreparsedData
    HidD_GetInputReport
    HidD_SetOutputReport
    HidD_GetFeature
    HidD_SetFeature
    HidD_GetNumInputBuffers
    HidD_SetNumInputBuffers
    HidP_GetCaps
    HidP_GetButtonCaps
    HidP_GetValueCaps
    HidP_MaxUsageListLength
    HidP_GetUsages
    HidP_GetUsagesEx
    HidP_GetUsageValue
    HidP_GetScaledUsageValue
    HidP_SetUsages
    HidP_SetUsageValue
DEF
cat > dinput8.def <<'DEF'
LIBRARY dinput8.dll
EXPORTS
    DirectInput8Create
DEF
cat > xenora_hid_fixture.def <<'DEF'
LIBRARY xenora_hid_fixture.dll
EXPORTS
    FixturePublish
DEF
for module in kernel32 setupapi hid dinput8 xenora_hid_fixture; do
    link /lib "/def:$module.def" /machine:x64 "/out:$module.lib"
done
"$clang" --target=x86_64-pc-windows-msvc -O1 -Wall -Wextra -Werror \
    -ffreestanding -fno-builtin -fno-stack-protector -fno-vectorize -fno-slp-vectorize \
    -c "$here/hid_dinput8.c" -o guest.obj
link /entry:entry /subsystem:console /nodefaultlib /timestamp:0 /machine:x64 \
    /out:hid_dinput8.exe guest.obj kernel32.lib setupapi.lib hid.lib dinput8.lib xenora_hid_fixture.lib
if [ "$mode" = "--check" ]; then
    cmp hid_dinput8.exe "$here/hid_dinput8.exe"
else
    cp hid_dinput8.exe "$here/hid_dinput8.exe"
fi
