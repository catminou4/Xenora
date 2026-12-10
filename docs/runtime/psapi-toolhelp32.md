# Toolhelp32 snapshots and PSAPI process inspection

This page describes the guest Toolhelp32 snapshot engine in `kernel32.dll` and
the process-inspection surface of `psapi.dll` together with its
`kernel32.dll!K32*` mirrors and the `api-ms-win-core-psapi-*` API sets
(issue #2981). Both surfaces describe the synthetic Xenora machine: one guest
process, its deterministic threads, its loaded images, its public heaps and the
guest address space Xenora actually maintains. Nothing here reads a host
process, and agreement with the documented Microsoft contracts is not a
comparison with Windows or Xbox.

The implementation lives in `crates/loader/src/services/snapshot.rs` and
`crates/loader/src/services/psapi.rs`; the typed declarations are entries in
`crates/loader/runtime/services.txt`, so the generated Win64 adapters in
`runtime_table.rs` dispatch every export.

## Toolhelp32 snapshots

`CreateToolhelp32Snapshot(dwFlags, th32ProcessID)` captures the requested
lists when it is called and answers a handle that `CloseHandle` releases.
Later guest activity never mutates a captured list; every enumeration walks
the frozen copy, one entry per call, and answers `ERROR_NO_MORE_FILES` (18) at
the end. No cursor is shared between lists.

| Flag | Value | Captured |
| --- | --- | --- |
| `TH32CS_SNAPHEAPLIST` | `0x1` | Public heaps of the calling process |
| `TH32CS_SNAPPROCESS` | `0x2` | The calling process and its synthetic children |
| `TH32CS_SNAPTHREAD` | `0x4` | Live threads of the calling process |
| `TH32CS_SNAPMODULE` | `0x8` | Main image, package images and dynamic loads |
| `TH32CS_SNAPMODULE32` | `0x10` | Accepted; the x64 machine has no 32-bit modules, so the list is empty |
| `TH32CS_SNAPALL` | `0xf` | The four lists above |
| `TH32CS_INHERIT` | `0x8000_0000` | Accepted alongside a list flag; child processes do not share the handle table, so nothing becomes inheritable. On its own it requests no list and the call fails like a zero flag |

Only the heap and module lists are scoped by `th32ProcessID`; for a process or
thread list the id is ignored and every process is included. A zero flag value,
`TH32CS_INHERIT` without a list flag, an undefined bit, or a scoped list with
an id other than 0 and the calling process fails with
`ERROR_INVALID_PARAMETER` and answers `INVALID_HANDLE_VALUE`. Every enumeration call validates its handle: a closed
handle, a plain file handle or any other object answers `ERROR_INVALID_HANDLE`.

`TH32CS_SNAPMODULE32` alone is a valid request with an empty module list; it is
not an alias for the 64-bit list.

### Structure sizes and offsets

Every `dwSize` (or `SIZE_T dwSize` for the heap structures) must equal the x64
size exactly; another value fails with `ERROR_BAD_LENGTH` (24) and leaves the
enumeration cursor untouched.

| Structure | Size | Fields used |
| --- | --- | --- |
| `PROCESSENTRY32` | 304 | pid `8`, cntThreads `0x1c`, parent `0x20`, base priority `0x24`, name `0x2c` (`char[260]`) |
| `PROCESSENTRY32W` | 568 | same offsets, name `0x2c` (`WCHAR[260]`) |
| `THREADENTRY32` | 28 | thread id `8`, owner pid `12`, base priority `16` |
| `MODULEENTRY32` | 568 | base `24`, size `32`, hModule `40`, name `48` (`char[256]`), path `304` (`char[260]`) |
| `MODULEENTRY32W` | 1080 | base `24`, size `32`, hModule `40`, name `48`, path `560` (`WCHAR[260]`) |
| `HEAPLIST32` | 32 | pid `8`, heap id `16`, flags `24` |
| `HEAPENTRY32` | 56 | handle `8`, address `16`, block size `24`, flags `32`, lock count `36`, pid `44`, heap id `48` |

Names are truncated to one less than their fixed capacity and always carry a
terminating NUL; the narrow forms replace a non-ASCII byte with `?`.

### Enumerated values

- **Processes.** The calling process answers its real id, image name (the
  loaded executable's name, or `xenora-guest.exe` when the harness loaded no
  spawn image), its live thread count, its parent id and the process-wide base
  priority (8 plus the guest's `SetThreadPriority` delta, clamped to 0..31).
  `cntUsage`, `th32DefaultHeapID`, `th32ModuleID` and `dwFlags` are zero.
  Synthetic children follow, each with thread count 1 and the image name it
  was launched as, in ascending pid order. Only the calling process owns an
  address space, so a snapshot naming a child id is refused rather than
  invented.
- **Threads.** Every thread in the scheduler's table whose exit has not been
  recorded, in table order, with its exact id, owner and base priority.
  `tpDeltaPri` and `dwFlags` are zero. A harness that never attaches the
  scheduler has no live thread, and the list is honestly empty.
- **Modules.** Main image first, then package debug images, then dynamic
  `LoadLibrary` loads in load order. Each entry reports the image base, its
  mapped size, the same value as `hModule`, the file name and the synthetic
  drive path `C:\<name>`.   `th32ModuleID` is 1 and both usage counters are
  `0xffff`, inert values Xenora reports because no module reference counting
  exists.
- **Heaps.** The public heaps of the calling process: the process heap marked
  `HF32_DEFAULT`, then the private heaps in creation order. The hidden
  local-memory backing heap is an implementation detail and is not listed.

### Heap blocks

`Heap32First(entry, th32ProcessID, heap)` begins a walk of one live public
heap; the process id must be 0 or the calling process and the handle must be a
public heap of it, otherwise the call fails with `ERROR_INVALID_PARAMETER`.
Blocks are reported in address order as `LF32_FIXED` entries with their exact
allocation size, a zero lock count and the owning process and heap. The walk is
stateless: `Heap32Next` continues from the address stored in the caller's
entry, so the entry must be passed back unchanged. `ERROR_NO_MORE_FILES` ends
the walk; a heap without live blocks answers it on the first call. There are no
free blocks or arena metadata to report, because the Xenora heap model tracks
busy allocations only.

### Toolhelp32ReadProcessMemory

The call copies from the calling process only. A foreign process id fails with
`ERROR_INVALID_PARAMETER`; a zero size succeeds and reports zero bytes. The
copy is page-bounded: every readable prefix is copied and reported through the
`lpBytesRead` output even when a later page is not readable, and the call then
fails with `ERROR_PARTIAL_COPY` (299). A single unreadable source copies
nothing and reports zero.

## PSAPI

`psapi.dll` exports the PSAPI names directly; `kernel32.dll` exports the same
handlers under their `K32*` names, and the `api-ms-win-core-psapi-l1-1-0.dll`,
`api-ms-win-core-psapi-ansi-l1-1-0.dll` and
`api-ms-win-core-psapi-obsolete-l1-1-0.dll` API sets resolve to both modules.
Every handler that takes an `hProcess` accepts `(HANDLE)-1`, the documented
current-process pseudo-handle, or an `OpenProcess` handle owned by the calling
process; anything else fails with `ERROR_INVALID_HANDLE`.

### Process and module enumeration

- **`EnumProcesses`** answers the calling process and its live synthetic
  children. Following the documented Remarks, the function succeeds even when
  the buffer is too small: `lpcbNeeded` is the number of bytes returned in the
  caller's array, not the size of the whole list, and there is no error to
  signal truncation. A zero buffer or zero size succeeds and reports zero.
- **`EnumProcessModules` / `EnumProcessModulesEx`** answer module base
  addresses in the same order as `Module32`. `lpcbNeeded` is always the byte
  count of the whole list; a short buffer is filled with the entries that fit
  and still succeeds, which is how the documented caller learns to retry with a
  larger array. `LIST_MODULES_64BIT`, `LIST_MODULES_DEFAULT` and
  `LIST_MODULES_ALL` report every image; `LIST_MODULES_32BIT` reports an empty
  list because the machine has no 32-bit images. Another filter value fails
  with `ERROR_INVALID_PARAMETER`.
- **`GetModuleInformation`** fills the 24-byte `MODULEINFO` with the image
  base, mapped size and entry point. A `cb` below 24 fails with
  `ERROR_INSUFFICIENT_BUFFER`; an address that is not an image fails with
  `ERROR_INVALID_HANDLE`, except for a loaded built-in service module, which
  has no image to describe and answers `ERROR_NOT_SUPPORTED`.
- **`GetModuleBaseNameA/W`** and **`GetModuleFileNameExA/W`** answer the file
  name and the synthetic `C:\<name>` path. A name longer than the buffer is
  truncated and NUL-terminated, and the return value is the number of
  characters copied; a zero buffer size fails with
  `ERROR_INSUFFICIENT_BUFFER`. A null module handle selects the main image.
- **`GetProcessImageFileNameA/W`** and **`GetMappedFileNameA/W`** answer NT
  device paths: `C:\dir\file` becomes `\Device\HarddiskVolume1\dir\file`.
  `GetMappedFileName` recognizes the images Xenora mapped and every live
  file-backed `MapViewOfFile` view; private memory, unbacked addresses and heap
  addresses fail with `ERROR_FILE_INVALID` (1006). `GetMappedFileName` has a
  documented short-buffer answer: when the name does not fit, it is truncated
  to `nSize` characters including its terminator, the call returns `nSize`, and
  the last error is `ERROR_INSUFFICIENT_BUFFER`. `GetProcessImageFileName` has
  no such answer; a buffer that cannot hold the name and its terminator returns
  0 with `ERROR_INSUFFICIENT_BUFFER`.

### Memory and working set

- **`GetProcessMemoryInfo`** accepts the exact 72, 80 or 96-byte `cb` of
  `PROCESS_MEMORY_COUNTERS`, `_EX` and `_EX2`; another size fails with
  `ERROR_INSUFFICIENT_BUFFER` rather than guessing a prefix. The counters come
  from `GuestMemory`, not from host resident memory: `WorkingSetSize` is every
  committed byte of the guest address space, and `PrivateUsage` and
  `PagefileUsage` are the committed bytes that are not file-backed: images and
  every `MapViewOfFile` section view, including pagefile-backed ones, are
  shared commit, while all heaps, stacks, `VirtualAlloc` blocks and graphics
  buffers are private. The `_EX2` extension reports the private working set and
  the remainder as shared commit. Peak values are the highest this process has
  observed. No page faults are modeled, so `PageFaultCount` and the quota
  counters are zero.
- **`GetPerformanceInfo`** requires `cb == 104`. `PageSize` is 4096,
  `CommitTotal` counts every committed page, `CommitLimit` and
  `PhysicalTotal` are the same two-`DYNAMIC_BUDGET` capacity
  `GlobalMemoryStatusEx` reports, `PhysicalAvailable` is the remainder,
  `HandleCount` is the live guest object handle count, `ProcessCount` includes
  synthetic children and `ThreadCount` is the live thread count. System cache
  and kernel counters are zero because the synthetic machine has no such
  pools.
- **`QueryWorkingSet`** writes the entry count first and then one word per
  committed page: protection in the low five bits, `ShareCount = 1`, the shared
  bit (bit 8) for images and mapped sections, and the page frame number in the
  upper bits. The
  required count is exact and never truncated; a short buffer writes that count
  and fails with `ERROR_BAD_LENGTH`, the documented two-step form.
- **`QueryWorkingSetEx`** walks the caller's 16-byte
  `PSAPI_WORKING_SET_EX_INFORMATION` entries: `Valid`, `ShareCount = 1`,
  `Win32Protection` from `VirtualQuery`, and `Shared` for every `MEM_MAPPED`
  region, whether an image or a pagefile-backed section.
  An uncommitted or unbacked address answers `Valid = 0` with the `Bad` bit.
  A `cb` that is not a multiple of 16 fails with `ERROR_BAD_LENGTH`.
  `InitializeProcessForWsWatch`, `EmptyWorkingSet`, `GetWsChanges` and
  `GetWsChangesEx` are accepted; no page faults are modeled, so the watch
  records are empty. `GetWsChangesEx` publishes its 24-byte record size through
  the input/output `cb`.
- **`EnumDeviceDrivers`** succeeds with a zero required byte count because the
  synthetic machine has no kernel-mode drivers; `GetDeviceDriverBaseNameA/W`
  and `GetDeviceDriverFileNameA/W` validate the buffer size first
  (`ERROR_INSUFFICIENT_BUFFER` for zero) and then fail with
  `ERROR_INVALID_PARAMETER`, since the empty list never returns an image base.
  **`EnumPageFilesA/W`** succeeds with an empty list: the synthetic paging file
  is a capacity policy, not a file object.

## Bounds

The snapshot engine caps a captured list at 1024 threads, 256 modules and 256
heaps, and every guest-controlled walk is finite: the working-set page walk is
bounded by the 64 MiB guest address space and reports its exact count, and heap
walks follow the allocated blocks of one heap. These are Xenora policy limits,
not limits the documented APIs state. A snapshot handle occupies one entry of
the guest handle table and is released only by `CloseHandle`; it is not
duplicable, so `DuplicateHandle` fails with `ERROR_NOT_SUPPORTED`.

## Verification

Local synthetic evidence on Apple Silicon:

- `crates/loader/tests/runtime_psapi_toolhelp.rs` drives every Toolhelp32 and
  PSAPI handler, representative `K32*` mirrors and a psapi API-set alias through
  the generated adapters: flag and handle validation, exact structure sizes,
  end-of-list errors, `EnumProcesses` short buffers, module short buffers,
  `GetMappedFileName` truncation and `GetProcessImageFileName` refusal,
  working-set protection and validity bits, and the memory and performance
  counters.
- `fixtures/pe/psapi-toolhelp32/` is an original freestanding PE32+ x86-64
  witness built by the native ARM64 Clang and LLD; `build.sh --check` rebuilds
  both images byte for byte. The guest creates a suspended worker, a private
  heap with blocks including an 18 MiB private block, a loaded auxiliary DLL, a
  file-backed view and private pages, then checks the process, thread, module
  and heap enumerations, the documented failure paths and every PSAPI group
  from inside the guest, including the exact working-set count above 4096
  pages, exiting with the failing check's own code.
- `crates/loader/tests/guest_psapi_toolhelp.rs` runs that witness on the ARM64
  dynamic binary translator at scheduler quanta 1 and 64 and on the x86-64
  interpreter; all three complete with status 0.

The expectations are derived from the public Microsoft Learn pages for
`tlhelp32.h` and `psapi.h` (including the `EnumProcesses` and
`EnumProcessModulesEx` short-buffer Remarks and the `GetMappedFileName`
truncation contract), not from a run. The synthetic device paths, the 4096-byte
page size, the driver and page-file emptiness, the private-versus-image
accounting and the bound values are Xenora policy. No Windows or Xbox
comparison, commercial-title compatibility or game execution is claimed, and
independent maintainer acceptance remains pending.
