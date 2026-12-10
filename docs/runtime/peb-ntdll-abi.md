# Win64 process environment and native runtime ABI

The PE32+ loader constructs a guest-owned Process Environment Block (PEB),
loader data and normalized process parameters for each synthetic process. The
Thread Environment Block (TEB) of each guest thread points to that process's
PEB. Native runtime calls are guest services over the existing memory, clock,
thread and module models. These are desktop Windows-shaped interfaces for
original PE fixtures. Console layout, kernel behavior and game execution
remain unverified.

## Guest memory records

The selected layouts are the x64 Windows 10 22H2 public-symbol layout. Only
the listed fields have meaning in Xenora. The process metadata occupies a bounded mapped guest span selected by the
memory allocator after the image, stack and TEB ranges have been reserved.
Each process owns its own mapping. It reserves up to 512 loader-entry slots,
257 public heap handles, 64 KiB each for image, command-line and directory
strings, and a 1 MiB UTF-16 environment. Image loading also observes the
existing module-graph and memory bounds.

| Record | Supported offsets and types |
| --- | --- |
| TEB | `0x08` stack base, `0x10` stack limit, `0x30` self, `0x40` process ID, `0x48` thread ID, `0x58` static TLS array, `0x60` PEB pointer (all eight-byte fields) |
| PEB | `0x002` debugger byte, `0x010` image base, `0x018` loader data, `0x020` process parameters, `0x030` process heap, `0x0b8` processor count (DWORD), `0x0e8` number of heaps (DWORD), `0x0ec` maximum heap count (DWORD), `0x0f0` heap handle array |
| Version in PEB | `0x118` major (DWORD), `0x11c` minor (DWORD), `0x120` build (WORD), `0x124` platform (DWORD). The synthetic version is 10.0.19045, platform 2, consistent with `GetVersionEx` and `RtlGetVersion`. |
| Loader data | Length and initialized byte, circular `LIST_ENTRY` heads at `0x10`, `0x20`, `0x30` |
| Loader entry | Links at `0x00`, `0x10`, `0x20`; base `0x30`, entry point `0x38`, image size `0x40`, full and base `UNICODE_STRING` at `0x48`/`0x58`, flags `0x68`, legacy load count `0x6c`, reference count `0x114` |
| Process parameters | Normalized flag `0x08`, standard handles `0x20`/`0x28`/`0x30`, current-directory string `0x38`, image path `0x60`, command line `0x70`, environment pointer `0x80` and byte size `0x3f0` |

A counted string has 16-bit byte length and maximum length, four padding
bytes and an eight-byte guest pointer. Process strings and the multi-string
UTF-16 environment have bounded storage and terminating NULs. Runtime
changes to current directory, standard handles and the Win32 environment
update the corresponding record. The heap array describes the process heap
and guest-created private heaps. The debugger byte starts at zero; the
standard debugging queries report the synthetic state.

The public types in Microsoft Learn reserve many of these members and warn
that the structures can change. In particular, the Windows 10 22H2 heap
count at `0xe8` and build number at `0x120` differ from some informal offset
lists. Xenora does not claim a version-independent private Windows ABI.

The load-order and memory-order lists contain the root image and mapped PE
DLLs; memory order is sorted by image base. The initialization list contains
DLLs in their completed attach order. The root EXE is absent from that list.
Built-in import dispatch identities, including the resident NTDLL handle for
`GetProcAddress`, have no PE images and are absent from all three lists. A retained image's entry stays valid across references; final
unload removes the entry after module lifecycle cleanup. A native load whose
output cell becomes inaccessible during initialization releases that call’s
reference through normal detach before returning an access error. Static package
images retain their package ownership. `DisableThreadLibraryCalls` opts an
eligible loaded DLL out of worker notices; static TLS requires notification.

## Native services

The generated runtime table declares the following partial contracts.
All handles, pointers and mapped memory are synthetic guest values.

| Service | Bounded contract |
| --- | --- |
| `NtQueryInformationProcess` | Classes 0, 7, 20, 26, 27, 29 and 36 for the current process. Basic information exposes PEB, PID, parent PID, pending exit status and affinity; debugger/WOW64 answers are zero, the image name is counted UTF-16 and handle count, break flag and cookie are guest-local. |
| `NtSetInformationProcess` | Class 29 stores the synthetic break-on-termination flag. This has no host privilege or termination effect. |
| `NtQueryInformationThread` | Classes 0 and 9 expose the local thread's TEB, IDs, exit status, priority and recorded start address. A terminated worker retains the exit status and start address while its handle exists; its TEB is reclaimed. |
| `NtQuerySystemInformation` | Classes 0, 1, 2, 3 and 5 describe the bounded simulated machine, one AMD64 processor by default, 4 KiB pages, synthetic memory/time counters and local process/thread records. |
| `NtQueryVirtualMemory` | Class 0 uses the same 48-byte `MEMORY_BASIC_INFORMATION` serialization as `VirtualQuery`; class 2 names known guest VFS file mappings. |
| `NtAllocateVirtualMemory`, `NtFreeVirtualMemory`, `NtProtectVirtualMemory` | Use native in/out base and size pointers over the guest reservation, commitment, decommit, release and protection implementation. The common virtual allocator preserves its existing 64 KiB reserve alignment and 4 KiB commit granularity. ZeroBits must be zero. |
| `RtlGetVersion`, `RtlVerifyVersionInfo` | Version records with Win64 sizes 276/284; comparison requires the extended structure and documented condition mask. |
| `RtlPcToFileHeader` | Both `ntdll.dll` and `kernel32.dll` identities resolve mapped PE images containing a PC. Unmapped addresses answer null. |
| `RtlNtStatusToDosError` | Known guest native statuses have explicit Win32 mappings. Unknown status conversion uses `ERROR_MR_MID_NOT_FOUND`; the exact Windows conversion for `STATUS_AUTH_TAG_MISMATCH` remains a research item. |
| `RtlInitUnicodeString`, `RtlInitAnsiString`, `RtlCreateUnicodeString`, `RtlFreeUnicodeString`, `RtlFreeAnsiString`, `RtlCompareUnicodeString`, `RtlEqualUnicodeString`, `RtlUnicodeStringToAnsiString` | Bounded counted descriptors, guest-owned allocations for created strings, comparisons with optional code-unit case mapping and the runtime's UTF-8 ANSI codepage. |
| `LdrLoadDll`, `LdrUnloadDll`, `LdrGetDllHandle`, `LdrGetProcedureAddress`, `LdrAddRefDll` | Delegate to the existing closed-world module catalog, export and reference lifecycle. Loader callbacks use the same guest execution path as `LoadLibrary` and `FreeLibrary`. Ordinary provisioned names and the supported refcount flags are accepted; arbitrary search paths and reserved flags are refused. |

Fixed-size process and thread queries check the class's required byte count;
variable records report the required size and pointers within the guest
output buffer. Invalid pointers and short buffers receive explicit native
statuses. The synthetic system performance counters and time-of-day values
are based on the runtime's clock/memory state. Windows kernel instrumentation
and real process cookies remain unmodeled. Direct foreign process memory
operations remain outside the local guest VM contract.

## Reproduction and evidence

```sh
fixtures/pe/peb-ntdll-abi/build.sh --check
fixtures/pe/peb-ntdll-abi/build.sh artifacts/peb-ntdll/fixtures
cargo test --locked -p xenora-loader --test guest_peb_ntdll_abi
```

The original freestanding fixture package contains one EXE, a static import
DLL and a dynamically loaded DLL with a PE TLS directory. Guest instructions
read `GS:[0x30]` and `GS:[0x60]`, traverse all three linked lists and inspect
counted strings. The guest checks native queries, allocation/protection
round trips and errors, loader refcounts, PC lookup before and after unload,
worker identity and TLS/DllMain ordering through `CreateThread` and
`_beginthreadex`. It also checks heap-list maintenance, mapped VFS section
names, a dynamically loaded image importing the static provider, and the
resident NTDLL identity. A negative control releases the load output cell
during the DLL’s process attach callback, checks detach, and confirms the
module disappears before a successful retry. A separate same-image child witness checks isolated
process parameters and process enumeration. Both witnesses passed locally
on ARM64 macOS under the DBT and interpreter with scheduler quanta 1 and 64,
including preferred and rebased explicit package placement (class A,
`CLAIM-GUEST-PEB-NTDLL-ABI`). Independent runtime rerun and maintainer acceptance
remain pending.

## Public sources and scope

- Microsoft Learn [TEB](https://learn.microsoft.com/en-us/windows/win32/api/winternl/ns-winternl-teb), [PEB](https://learn.microsoft.com/en-us/windows/win32/api/winternl/ns-winternl-peb), [PEB loader data](https://learn.microsoft.com/en-us/windows/win32/api/winternl/ns-winternl-peb_ldr_data) and [process parameters](https://learn.microsoft.com/en-us/windows/win32/api/winternl/ns-winternl-rtl_user_process_parameters) document the public subset and version caveats.
- Public Windows 10 22H2 x64 symbol-derived layouts for [_PEB](https://www.vergiliusproject.com/kernels/x64/windows-10/22h2/_PEB), [_TEB](https://www.vergiliusproject.com/kernels/x64/windows-10/22h2/_TEB), [_PEB_LDR_DATA](https://www.vergiliusproject.com/kernels/x64/windows-10/22h2/_PEB_LDR_DATA), [_LDR_DATA_TABLE_ENTRY](https://www.vergiliusproject.com/kernels/x64/windows-10/22h2/_LDR_DATA_TABLE_ENTRY) and [_RTL_USER_PROCESS_PARAMETERS](https://www.vergiliusproject.com/kernels/x64/windows-10/22h2/_RTL_USER_PROCESS_PARAMETERS) establish the chosen offsets.
- Microsoft Learn [DLL entry notifications](https://learn.microsoft.com/en-us/windows/win32/dlls/dllmain), [DisableThreadLibraryCalls](https://learn.microsoft.com/en-us/windows/win32/api/libloaderapi/nf-libloaderapi-disablethreadlibrarycalls) and [PE/COFF format](https://learn.microsoft.com/en-us/windows/win32/debug/pe-format) describe module/TLS lifetime and image metadata.
- Microsoft Learn [process query](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntqueryinformationprocess), [thread query](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntqueryinformationthread), [system query](https://learn.microsoft.com/en-us/windows/win32/api/winternl/nf-winternl-ntquerysysteminformation), [memory information](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/ns-ntifs-_memory_basic_information), [virtual allocation](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntallocatevirtualmemory) and [virtual free](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-zwfreevirtualmemory) describe native signatures and supported public contracts.
- Microsoft Learn [RtlGetVersion](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-rtlgetversion), [RtlVerifyVersionInfo](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-rtlverifyversioninfo), [status values (MS-ERREF)](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-erref/596a1078-e883-4972-9bbc-49e60bebca55) and [RtlInitUnicodeString](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/wdm/nf-wdm-rtlinitunicodestring) specify runtime conventions. Windows NLS tables and the full undocumented native error mapping have not been independently compared.
