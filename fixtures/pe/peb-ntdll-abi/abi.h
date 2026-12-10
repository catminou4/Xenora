/* SPDX-License-Identifier: GPL-3.0-or-later */
#ifndef XENORA_PEB_FIXTURE_ABI_H
#define XENORA_PEB_FIXTURE_ABI_H

/* Original freestanding fixture types. The Win64 offsets are from publicly
   visible Windows 10 22H2 type layouts and the Microsoft Win32 declarations. */
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef int i32;
typedef u64 handle;
typedef u32 status;
#define IMPORT __declspec(dllimport)
#define EXPORT __declspec(dllexport)
#define W(text) ((const u16 *)L##text)
#define PROCESS ((handle)-1)
#define THREAD ((handle)-2)
#define SUCCESS 0u
#define INVALID_INFO_CLASS 0xc0000003u
#define LENGTH_MISMATCH 0xc0000004u
#define ACCESS_VIOLATION 0xc0000005u
#define INVALID_HANDLE 0xc0000008u
#define INVALID_PARAMETER 0xc000000du
#define DLL_NOT_FOUND 0xc0000135u
#define INFINITE 0xffffffffu

typedef struct { u16 length, maximum; u32 padding; const u16 *buffer; } Unicode;
typedef struct { u16 length, maximum; u32 padding; const char *buffer; } Ansi;
typedef struct Link { struct Link *next, *previous; } Link;
typedef struct {
    Link links[3];
    u64 base, entry;
    u32 image_size, padding;
    Unicode full_name, base_name;
    u32 flags;
    u16 load_count;
} LdrEntry;
_Static_assert(sizeof(Unicode) == 16, "Win64 counted string");
_Static_assert(__builtin_offsetof(LdrEntry, base) == 0x30, "DllBase");
_Static_assert(__builtin_offsetof(LdrEntry, base_name) == 0x58, "BaseDllName");
_Static_assert(__builtin_offsetof(LdrEntry, load_count) == 0x6c, "ObsoleteLoadCount");

typedef struct { u32 exit_status, padding; u64 peb, affinity; i32 priority; u32 pad; u64 pid, parent; } ProcessBasic;
typedef struct { u32 exit_status, padding; u64 teb, pid, tid, affinity; i32 priority, base_priority; } ThreadBasic;
typedef struct {
    u64 base, allocation_base;
    u32 allocation_protect, padding;
    u64 region_size;
    u32 state, protect, type, reserved;
} MemoryBasic;
typedef struct {
    u32 size, major, minor, build, platform;
    u16 service_pack[128], sp_major, sp_minor, suite;
    u8 product, reserved;
} VersionEx;
_Static_assert(sizeof(ProcessBasic) == 48, "PROCESS_BASIC_INFORMATION");
_Static_assert(sizeof(ThreadBasic) == 48, "THREAD_BASIC_INFORMATION");
_Static_assert(sizeof(MemoryBasic) == 48, "MEMORY_BASIC_INFORMATION");
_Static_assert(sizeof(VersionEx) == 284, "OSVERSIONINFOEXW");

IMPORT __declspec(noreturn) void ExitProcess(u32);
IMPORT u32 GetCurrentProcessId(void);
IMPORT u32 GetCurrentThreadId(void);
IMPORT handle GetProcessHeap(void);
IMPORT handle HeapCreate(u32, u64, u64);
IMPORT int HeapDestroy(handle);
IMPORT handle CreateFileW(const u16 *, u32, u32, void *, u32, u32, handle);
IMPORT int WriteFile(handle, const void *, u32, u32 *, void *);
IMPORT handle CreateFileMappingW(handle, void *, u32, u32, u32, const u16 *);
IMPORT void *MapViewOfFile(handle, u32, u32, u32, u64);
IMPORT int UnmapViewOfFile(void *);
IMPORT int DeleteFileW(const u16 *);

IMPORT const u16 *GetCommandLineW(void);
IMPORT u32 GetModuleFileNameW(handle, u16 *, u32);
IMPORT handle GetModuleHandleW(const u16 *);
IMPORT void *GetProcAddress(handle, const char *);
IMPORT int IsDebuggerPresent(void);
IMPORT int CheckRemoteDebuggerPresent(handle, int *);
IMPORT int DisableThreadLibraryCalls(handle);
IMPORT int CreateDirectoryW(const u16 *, void *);
IMPORT int SetCurrentDirectoryW(const u16 *);
IMPORT u32 GetCurrentDirectoryW(u32, u16 *);
IMPORT int SetCurrentDirectoryA(const char *);
IMPORT u32 GetCurrentDirectoryA(u32, char *);
IMPORT handle GetStdHandle(u32);
IMPORT int SetStdHandle(u32, handle);
IMPORT int SetEnvironmentVariableA(const char *, const char *);
IMPORT u32 GetEnvironmentVariableA(const char *, char *, u32);
IMPORT handle CreateThread(void *, u64, u32 (*)(void *), void *, u32, u32 *);
IMPORT handle _beginthreadex(void *, u32, u32 (*)(void *), void *, u32, u32 *);
IMPORT u32 WaitForSingleObject(handle, u32);
IMPORT int CloseHandle(handle);
IMPORT handle LoadLibraryW(const u16 *);
IMPORT int FreeLibrary(handle);
IMPORT u32 GetLastError(void);
IMPORT void SetLastError(u32);

IMPORT status NtQueryInformationProcess(handle, u32, void *, u32, u32 *);
IMPORT status NtSetInformationProcess(handle, u32, const void *, u32);
IMPORT status NtQueryInformationThread(handle, u32, void *, u32, u32 *);
IMPORT status NtQuerySystemInformation(u32, void *, u32, u32 *);
IMPORT status NtQueryVirtualMemory(handle, const void *, u32, void *, u64, u64 *);
IMPORT status NtAllocateVirtualMemory(handle, void **, u64, u64 *, u32, u32);
IMPORT status NtProtectVirtualMemory(handle, void **, u64 *, u32, u32 *);
IMPORT status NtFreeVirtualMemory(handle, void **, u64 *, u32);
IMPORT status RtlGetVersion(VersionEx *);
IMPORT status RtlVerifyVersionInfo(const VersionEx *, u32, u64);
IMPORT void *RtlPcToFileHeader(const void *, void **);
IMPORT u32 RtlNtStatusToDosError(status);
IMPORT void RtlInitUnicodeString(Unicode *, const u16 *);
IMPORT void RtlInitAnsiString(Ansi *, const char *);
IMPORT int RtlCreateUnicodeString(Unicode *, const u16 *);
IMPORT void RtlFreeUnicodeString(Unicode *);
IMPORT i32 RtlCompareUnicodeString(const Unicode *, const Unicode *, u8);
IMPORT u8 RtlEqualUnicodeString(const Unicode *, const Unicode *, u8);
IMPORT status RtlUnicodeStringToAnsiString(Ansi *, const Unicode *, u8);
IMPORT void RtlFreeAnsiString(Ansi *);
IMPORT status LdrLoadDll(const u16 *, const u32 *, const Unicode *, handle *);
IMPORT status LdrUnloadDll(handle);
IMPORT status LdrGetDllHandle(const u16 *, const u32 *, const Unicode *, handle *);
IMPORT status LdrGetProcedureAddress(handle, const Ansi *, u32, void **);
IMPORT status LdrAddRefDll(u32, handle);

static inline u64 teb_address(void) {
    u64 value;
    __asm__ volatile("movq %%gs:0x30, %0" : "=r"(value));
    return value;
}
static inline u64 peb_address(void) {
    u64 value;
    __asm__ volatile("movq %%gs:0x60, %0" : "=r"(value));
    return value;
}
static inline u64 qword(u64 base, u64 offset) { return *(volatile u64 *)(base + offset); }
static inline u32 dword(u64 base, u64 offset) { return *(volatile u32 *)(base + offset); }
static inline u16 word(u64 base, u64 offset) { return *(volatile u16 *)(base + offset); }
static inline u8 byte(u64 base, u64 offset) { return *(volatile u8 *)(base + offset); }
static inline int wide_equal(const u16 *a, const u16 *b) {
    if (!a || !b) return 0;
    while (*a == *b) { if (!*a) return 1; ++a; ++b; }
    return 0;
}
static inline int wide_equal_folded(const u16 *a, const u16 *b) {
    if (!a || !b) return 0;
    for (;;) {
        u16 x = *a++, y = *b++;
        if (x >= 'A' && x <= 'Z') x += 'a' - 'A';
        if (y >= 'A' && y <= 'Z') y += 'a' - 'A';
        if (x != y) return 0;
        if (!x) return 1;
    }
}
static inline int counted_equal(const Unicode *a, const u16 *b) {
    unsigned units = 0;
    while (b[units]) ++units;
    if (a->length != units * 2 || a->maximum < a->length + 2 || !a->buffer) return 0;
    return wide_equal_folded(a->buffer, b);
}
#define CHECK(condition, code) do { if (!(condition)) ExitProcess(code); } while (0)
#endif
