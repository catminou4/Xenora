/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef XENORA_PSAPI_TOOLHELP32_ABI_H
#define XENORA_PSAPI_TOOLHELP32_ABI_H

/* Original freestanding declarations. Sizes and offsets follow the public
   Win64 layouts in tlhelp32.h and psapi.h. */

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef int i32;
typedef unsigned long long u64;
typedef u64 handle;

#define IMPORT __declspec(dllimport)
#define EXPORT __declspec(dllexport)
#define W(text) ((const u16 *)L##text)
#define PROCESS ((handle)-1)
#define INVALID_HANDLE_VALUE ((handle)-1)
#define INFINITE 0xffffffffu

/* Win32 error codes used by the witness. */
#define ERROR_INVALID_HANDLE 6u
#define ERROR_NO_MORE_FILES 18u
#define ERROR_BAD_LENGTH 24u
#define ERROR_NOT_ENOUGH_MEMORY 8u
#define ERROR_INVALID_PARAMETER 87u
#define ERROR_INSUFFICIENT_BUFFER 122u
#define ERROR_FILE_INVALID 1006u

/* Toolhelp32 snapshot flags. */
#define TH32CS_SNAPHEAPLIST 0x00000001u
#define TH32CS_SNAPPROCESS 0x00000002u
#define TH32CS_SNAPTHREAD 0x00000004u
#define TH32CS_SNAPMODULE 0x00000008u
#define TH32CS_SNAPMODULE32 0x00000010u
#define TH32CS_SNAPALL 0x0000000fu

/* PSAPI module filters. */
#define LIST_MODULES_32BIT 0x01u
#define LIST_MODULES_64BIT 0x02u

/* Memory constants. */
#define MEM_COMMIT 0x00001000u
#define MEM_RESERVE 0x00002000u
#define MEM_RELEASE 0x00008000u
#define MEM_MAPPED 0x00040000u
#define PAGE_READONLY 0x02u
#define PAGE_READWRITE 0x04u
#define FILE_MAP_READ 0x0004u
#define FILE_MAP_WRITE 0x0002u
#define CREATE_ALWAYS 2u
#define FILE_ATTRIBUTE_NORMAL 0x80u
#define GENERIC_READ 0x80000000u
#define GENERIC_WRITE 0x40000000u
#define CREATE_SUSPENDED 0x00000004u

typedef struct {
    u32 dwSize;
    u32 cntUsage;
    u32 th32ProcessID;
    u32 pad0;
    u64 th32DefaultHeapID;
    u32 th32ModuleID;
    u32 cntThreads;
    u32 th32ParentProcessID;
    i32 pcPriClassBase;
    u32 dwFlags;
    u16 szExeFile[260];
} ProcessEntryW;
_Static_assert(sizeof(ProcessEntryW) == 568, "PROCESSENTRY32W");
_Static_assert(__builtin_offsetof(ProcessEntryW, th32ProcessID) == 8, "th32ProcessID");
_Static_assert(__builtin_offsetof(ProcessEntryW, cntThreads) == 28, "cntThreads");
_Static_assert(__builtin_offsetof(ProcessEntryW, th32ParentProcessID) == 32, "parent");
_Static_assert(__builtin_offsetof(ProcessEntryW, pcPriClassBase) == 36, "priority");
_Static_assert(__builtin_offsetof(ProcessEntryW, szExeFile) == 44, "szExeFile");

typedef struct {
    u32 dwSize;
    u32 cntUsage;
    u32 th32ProcessID;
    u32 pad0;
    u64 th32DefaultHeapID;
    u32 th32ModuleID;
    u32 cntThreads;
    u32 th32ParentProcessID;
    i32 pcPriClassBase;
    u32 dwFlags;
    char szExeFile[260];
} ProcessEntryA;
_Static_assert(sizeof(ProcessEntryA) == 304, "PROCESSENTRY32");

typedef struct {
    u32 dwSize;
    u32 cntUsage;
    u32 th32ThreadID;
    u32 th32OwnerProcessID;
    i32 tpBasePri;
    i32 tpDeltaPri;
    u32 dwFlags;
} ThreadEntry;
_Static_assert(sizeof(ThreadEntry) == 28, "THREADENTRY32");

typedef struct {
    u32 dwSize;
    u32 th32ModuleID;
    u32 th32ProcessID;
    u32 GlblcntUsage;
    u32 ProccntUsage;
    u64 modBaseAddr;
    u32 modBaseSize;
    u32 pad0;
    u64 hModule;
    u16 szModule[256];
    u16 szExePath[260];
} ModuleEntryW;
_Static_assert(sizeof(ModuleEntryW) == 1080, "MODULEENTRY32W");
_Static_assert(__builtin_offsetof(ModuleEntryW, modBaseAddr) == 24, "modBaseAddr");
_Static_assert(__builtin_offsetof(ModuleEntryW, modBaseSize) == 32, "modBaseSize");
_Static_assert(__builtin_offsetof(ModuleEntryW, hModule) == 40, "hModule");
_Static_assert(__builtin_offsetof(ModuleEntryW, szModule) == 48, "szModule");
_Static_assert(__builtin_offsetof(ModuleEntryW, szExePath) == 560, "szExePath");

typedef struct {
    u32 dwSize;
    u32 th32ModuleID;
    u32 th32ProcessID;
    u32 GlblcntUsage;
    u32 ProccntUsage;
    u64 modBaseAddr;
    u32 modBaseSize;
    u32 pad0;
    u64 hModule;
    char szModule[256];
    char szExePath[260];
} ModuleEntryA;
_Static_assert(sizeof(ModuleEntryA) == 568, "MODULEENTRY32");

typedef struct {
    u64 dwSize;
    u32 th32ProcessID;
    u32 pad0;
    u64 th32HeapID;
    u32 dwFlags;
    u32 pad1;
} HeapList32;
_Static_assert(sizeof(HeapList32) == 32, "HEAPLIST32");

typedef struct {
    u64 dwSize;
    u64 hHandle;
    u64 dwAddress;
    u64 dwBlockSize;
    u32 dwFlags;
    u32 dwLockCount;
    u32 dwReserved;
    u32 th32ProcessID;
    u64 th32HeapID;
} HeapEntry32;
_Static_assert(sizeof(HeapEntry32) == 56, "HEAPENTRY32");

typedef struct { void *base; u32 size; u32 pad; void *entry; } ModuleInfo;
_Static_assert(sizeof(ModuleInfo) == 24, "MODULEINFO");

typedef struct {
    u32 cb;
    u32 PageFaultCount;
    u64 PeakWorkingSetSize;
    u64 WorkingSetSize;
    u64 QuotaPeakPagedPoolUsage;
    u64 QuotaPagedPoolUsage;
    u64 QuotaPeakNonPagedPoolUsage;
    u64 QuotaNonPagedPoolUsage;
    u64 PagefileUsage;
    u64 PeakPagefileUsage;
    u64 PrivateUsage;
    u64 PrivateWorkingSetSize;
    u64 SharedCommitUsage;
} ProcessMemoryCountersEx;
_Static_assert(sizeof(ProcessMemoryCountersEx) == 96, "PROCESS_MEMORY_COUNTERS_EX2");

typedef struct {
    u32 cb;
    u32 pad0;
    u64 CommitTotal;
    u64 CommitLimit;
    u64 CommitPeak;
    u64 PhysicalTotal;
    u64 PhysicalAvailable;
    u64 SystemCache;
    u64 KernelTotal;
    u64 KernelPaged;
    u64 KernelNonpaged;
    u64 PageSize;
    u32 HandleCount;
    u32 ProcessCount;
    u32 ThreadCount;
    u32 pad1;
} PerformanceInformation;
_Static_assert(sizeof(PerformanceInformation) == 104, "PERFORMANCE_INFORMATION");

typedef struct { void *VirtualAddress; u64 VirtualAttributes; } WorkingSetExInformation;
_Static_assert(sizeof(WorkingSetExInformation) == 16, "PSAPI_WORKING_SET_EX_INFORMATION");

/* kernel32 */
IMPORT handle GetCurrentProcess(void);
IMPORT u32 GetCurrentProcessId(void);
IMPORT u32 GetCurrentThreadId(void);
IMPORT handle GetProcessHeap(void);
IMPORT handle HeapCreate(u32 options, u64 initial, u64 maximum);
IMPORT u32 HeapDestroy(handle heap);
IMPORT void *HeapAlloc(handle heap, u32 flags, u64 bytes);
IMPORT u32 HeapFree(handle heap, u32 flags, void *block);
IMPORT void *VirtualAlloc(void *address, u64 size, u32 type, u32 protect);
IMPORT u32 VirtualFree(void *address, u64 size, u32 type);
IMPORT handle CreateFileW(const u16 *name, u32 access, u32 share, void *attributes,
                          u32 disposition, u32 flags, void *template_file);
IMPORT u32 WriteFile(handle file, const void *buffer, u32 bytes, u32 *written, void *overlapped);
IMPORT u32 DeleteFileW(const u16 *name);
IMPORT handle CreateFileMappingW(handle file, void *attributes, u32 protect, u32 high, u32 low,
                                 const u16 *name);
IMPORT void *MapViewOfFile(handle mapping, u32 access, u32 high, u32 low, u64 bytes);
IMPORT u32 UnmapViewOfFile(const void *address);
IMPORT void *LoadLibraryW(const u16 *name);
IMPORT u32 FreeLibrary(void *module);
IMPORT void *GetProcAddress(void *module, const char *name);
IMPORT handle CreateThread(void *attributes, u64 stack, u32 (*start)(void *), void *parameter,
                           u32 flags, u32 *id);
IMPORT u32 ResumeThread(handle thread);
IMPORT u32 WaitForSingleObject(handle object, u32 milliseconds);
IMPORT u32 CloseHandle(handle object);
IMPORT u32 GetLastError(void);
IMPORT void *GetModuleHandleW(const u16 *name);
IMPORT __declspec(noreturn) void ExitProcess(u32 code);

/* psapi.dll */
IMPORT u32 EnumProcesses(u32 *processes, u32 cb, u32 *needed);
IMPORT u32 EnumProcessModules(handle process, void **modules, u32 cb, u32 *needed);
IMPORT u32 EnumProcessModulesEx(handle process, void **modules, u32 cb, u32 *needed, u32 filter);
IMPORT u32 GetModuleInformation(handle process, void *module, ModuleInfo *info, u32 cb);
IMPORT u32 GetModuleBaseNameA(handle process, void *module, char *name, u32 size);
IMPORT u32 GetModuleBaseNameW(handle process, void *module, u16 *name, u32 size);
IMPORT u32 GetModuleFileNameExA(handle process, void *module, char *name, u32 size);
IMPORT u32 GetModuleFileNameExW(handle process, void *module, u16 *name, u32 size);
IMPORT u32 GetMappedFileNameA(handle process, void *address, char *name, u32 size);
IMPORT u32 GetMappedFileNameW(handle process, void *address, u16 *name, u32 size);
IMPORT u32 GetProcessImageFileNameA(handle process, char *name, u32 size);
IMPORT u32 GetProcessImageFileNameW(handle process, u16 *name, u32 size);
IMPORT u32 GetProcessMemoryInfo(handle process, void *counters, u32 cb);
IMPORT u32 GetPerformanceInfo(PerformanceInformation *info, u32 cb);
IMPORT u32 QueryWorkingSet(handle process, void *buffer, u32 cb);
IMPORT u32 QueryWorkingSetEx(handle process, void *buffer, u32 cb);
IMPORT handle OpenProcess(u64 access, u64 inherit, u32 pid);
IMPORT u32 EmptyWorkingSet(handle process);
IMPORT u32 EnumDeviceDrivers(void **drivers, u32 cb, u32 *needed);
IMPORT u32 GetDeviceDriverBaseNameA(void *address, char *name, u32 size);
IMPORT u32 EnumPageFilesA(void *callback, void *context);

/* kernel32.dll K32 mirrors */
IMPORT u32 K32EnumProcesses(u32 *processes, u32 cb, u32 *needed);
IMPORT u32 K32EnumProcessModules(handle process, void **modules, u32 cb, u32 *needed);
IMPORT u32 K32GetModuleInformation(handle process, void *module, ModuleInfo *info, u32 cb);
IMPORT u32 K32GetProcessMemoryInfo(handle process, void *counters, u32 cb);

/* Toolhelp32 */
IMPORT handle CreateToolhelp32Snapshot(u32 flags, u32 process_id);
IMPORT u32 Process32FirstW(handle snapshot, ProcessEntryW *entry);
IMPORT u32 Process32NextW(handle snapshot, ProcessEntryW *entry);
IMPORT u32 Process32First(handle snapshot, ProcessEntryA *entry);
IMPORT u32 Process32Next(handle snapshot, ProcessEntryA *entry);
IMPORT u32 Thread32First(handle snapshot, ThreadEntry *entry);
IMPORT u32 Thread32Next(handle snapshot, ThreadEntry *entry);
IMPORT u32 Module32FirstW(handle snapshot, ModuleEntryW *entry);
IMPORT u32 Module32NextW(handle snapshot, ModuleEntryW *entry);
IMPORT u32 Module32First(handle snapshot, ModuleEntryA *entry);
IMPORT u32 Module32Next(handle snapshot, ModuleEntryA *entry);
IMPORT u32 Heap32ListFirst(handle snapshot, HeapList32 *entry);
IMPORT u32 Heap32ListNext(handle snapshot, HeapList32 *entry);
IMPORT u32 Heap32First(HeapEntry32 *entry, u32 process_id, u64 heap);
IMPORT u32 Heap32Next(HeapEntry32 *entry);
IMPORT u32 Toolhelp32ReadProcessMemory(u32 process_id, const void *source, void *destination,
                                       u64 size, u64 *read);

#define CHECK(condition, code) do { if (!(condition)) ExitProcess(code); } while (0)

#endif
