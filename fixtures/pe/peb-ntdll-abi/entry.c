/* SPDX-License-Identifier: GPL-3.0-or-later */
#include "abi.h"

IMPORT handle StaticModule(void);
IMPORT u32 StaticEvents(void);
IMPORT u32 StaticDisabled(void);
IMPORT void SetLoadCell(void *);
static u64 main_peb, main_id, pid, exe_base, static_base, dynamic_base;
static volatile u64 worker_teb;
static u32 worker_tid;
static u8 system_buffer[8192];
static u16 text[256];
static u8 query_buffer[512];

typedef struct { u32 kind, reason, tid, pid; u64 peb; } Event;
typedef const Event *(*ReadEvent)(u32);
typedef u32 (*ReadCount)(void);

static LdrEntry *find_module(u64 address, const u16 *name, u32 expected_count) {
    u64 ldr = qword(main_peb, 0x18);
    LdrEntry *matched = 0;
    for (u32 which = 0; which < 3; ++which) {
        Link *head = (Link *)(ldr + 0x10 + which * 0x10);
        Link *previous = head;
        u32 seen = 0, bits = 0;
        u64 last = 0;
        for (Link *link = head->next; link != head; link = link->next) {
            CHECK(link && ++seen <= 3 && link->previous == previous && link->next, 20 + which);
            LdrEntry *entry = (LdrEntry *)((u64)link - which * 0x10);
            CHECK(entry->base && entry->image_size && entry->entry >= entry->base &&
                  entry->entry - entry->base < entry->image_size, 23 + which);
            CHECK(entry->full_name.length && entry->base_name.length && entry->flags, 26 + which);
            if (which == 1) CHECK(entry->base > last, 29);
            last = entry->base;
            u32 bit = entry->base == exe_base ? 1 : entry->base == static_base ? 2 :
                      entry->base == dynamic_base && dynamic_base ? 4 : 0;
            CHECK(bit && !(bits & bit), 30 + which);
            bits |= bit;
            if (entry->base == address && matched == 0) {
                CHECK(counted_equal(&entry->base_name, name), 33);
                matched = entry;
            }
            if (which == 2) CHECK((seen == 1 && bit == 2) || (seen == 2 && bit == 4), 34);
            previous = link;
        }
        CHECK(head->previous == previous && previous->next == head, 35 + which);
        CHECK(seen == expected_count - (which == 2 ? 1 : 0), 38 + which);
        CHECK(bits == ((dynamic_base ? 7 : 3) & (which == 2 ? 6 : 7)), 41 + which);
    }
    return matched;
}

static int environment_has(u64 parameters, const u16 *wanted) {
    const u16 *env = (const u16 *)qword(parameters, 0x80);
    u64 bytes = qword(parameters, 0x3f0);
    if (!env || bytes < 4 || bytes > 0x100000 || env[bytes / 2 - 1] != 0) return 0;
    for (u64 i = 0; i + 1 < bytes / 2 && env[i];) {
        if (wide_equal_folded(env + i, wanted)) return 1;
        do { ++i; } while (i < bytes / 2 && env[i]);
        ++i;
    }
    return 0;
}

static void check_peb(void) {
    u64 teb = teb_address();
    main_peb = peb_address();
    main_id = GetCurrentThreadId();
    pid = GetCurrentProcessId();
    CHECK(teb && main_peb && qword(teb, 0x30) == teb && qword(teb, 0x58) &&
          qword(teb, 0x40) == pid && qword(teb, 0x48) == main_id, 1);
    CHECK(byte(main_peb, 2) == 0 && !IsDebuggerPresent(), 2);
    int debugged = -1;
    CHECK(CheckRemoteDebuggerPresent(PROCESS, &debugged) && debugged == 0, 3);
    exe_base = qword(main_peb, 0x10);
    CHECK(exe_base == GetModuleHandleW(0) && word(exe_base, 0) == 0x5a4d, 4);
    CHECK(qword(main_peb, 0x30) == GetProcessHeap() && dword(main_peb, 0xe8) == 1 &&
          qword(qword(main_peb, 0xf0), 0) == GetProcessHeap(), 5);
    CHECK(dword(main_peb, 0x118) == 10 && dword(main_peb, 0x11c) == 0 &&
          word(main_peb, 0x120) == 19045 && dword(main_peb, 0x124) == 2 &&
          dword(main_peb, 0xb8) == 1, 6);
    u64 ldr = qword(main_peb, 0x18), params = qword(main_peb, 0x20);
    CHECK(ldr && byte(ldr, 4) == 1 && params && (dword(params, 8) & 1), 7);
    CHECK(GetModuleFileNameW(0, text, 256) && counted_equal((const Unicode *)(params + 0x60), text), 8);
    CHECK(counted_equal((const Unicode *)(params + 0x70), GetCommandLineW()) &&
          wide_equal_folded(GetCommandLineW(), W("C:\\probe\\peb-ntdll.exe \"hello world\"")), 9);
    CHECK(qword(params, 0x20) == GetStdHandle((u32)-10) &&
          qword(params, 0x28) == GetStdHandle((u32)-11) && qword(params, 0x30) == GetStdHandle((u32)-12), 10);
    handle original = GetStdHandle((u32)-11);
    CHECK(SetStdHandle((u32)-11, 0) && qword(params, 0x28) == 0 &&
          SetStdHandle((u32)-11, original) && qword(params, 0x28) == original, 11);
    CHECK(environment_has(params, W("PEB_INITIAL=present")), 12);
    CHECK(SetEnvironmentVariableA("PEB_UPDATED", "updated") && environment_has(params, W("PEB_UPDATED=updated")), 13);
    CHECK(CreateDirectoryW(W("C:\\peb-fixture"), 0) && SetCurrentDirectoryW(W("C:\\peb-fixture")), 14);
    CHECK(GetCurrentDirectoryW(256, text) && counted_equal((const Unicode *)(params + 0x38), text) &&
          wide_equal_folded(text, W("C:\\peb-fixture")), 15);
    char narrow[64];
    CHECK(SetCurrentDirectoryA("C:\\") && GetCurrentDirectoryA(64, narrow) == 3 &&
          counted_equal((const Unicode *)(params + 0x38), W("C:\\")), 18);
    handle heap = HeapCreate(0, 0, 0);
    u64 heaps = qword(main_peb, 0xf0);
    CHECK(heap && dword(main_peb, 0xe8) == 2 && qword(heaps, 0) == GetProcessHeap() && qword(heaps, 8) == heap &&
          HeapDestroy(heap) && dword(main_peb, 0xe8) == 1, 19);
    static_base = StaticModule();
    CHECK(static_base && StaticEvents() == 1 && StaticDisabled(), 16);
    LdrEntry *root = find_module(exe_base, W("peb-ntdll.exe"), 2);
    CHECK(root && counted_equal(&root->full_name, W("C:\\probe\\peb-ntdll.exe")) &&
          find_module(static_base, W("xenora_peb_static.dll"), 2), 17);
    CHECK(GetModuleHandleW(W("xenora_peb_static.dll")) == static_base &&
          GetModuleFileNameW(static_base, text, 256) && text[0], 44);
    Unicode name;
    handle handle_out = 0;
    RtlInitUnicodeString(&name, W("xenora_peb_static.dll"));
    CHECK(LdrGetDllHandle(0, 0, &name, &handle_out) == SUCCESS && handle_out == static_base, 45);
    RtlInitUnicodeString(&name, W("ntdll.dll"));
    CHECK(LdrGetDllHandle(0, 0, &name, &handle_out) == SUCCESS && handle_out == GetModuleHandleW(W("ntdll.dll")), 46);
    VersionEx version; version.size = 276;
    typedef status (*VersionFunction)(VersionEx *);
    VersionFunction dynamic_version = (VersionFunction)GetProcAddress(handle_out, "RtlGetVersion");
    CHECK(dynamic_version && dynamic_version(&version) == SUCCESS && version.build == 19045, 47);
    typedef void *(*PcFunction)(const void *, void **);
    PcFunction pc_lookup = (PcFunction)GetProcAddress(GetModuleHandleW(W("kernel32.dll")), "RtlPcToFileHeader");
    void *header = 0;
    CHECK(pc_lookup && pc_lookup((const void *)&check_peb, &header) == (void *)exe_base && header == (void *)exe_base, 48);


}

static void check_queries(void) {
    ProcessBasic p;
    u32 got = 0;
    CHECK(NtQueryInformationProcess(PROCESS, 0, &p, sizeof(p), &got) == SUCCESS && got == sizeof(p), 50);
    CHECK(p.peb == main_peb && p.pid == pid && p.parent == 0 && p.exit_status == 0x103 && p.affinity == 1, 51);
    p.peb = 0xdead;
    CHECK(NtQueryInformationProcess(PROCESS, 0, &p, 8, &got) == LENGTH_MISMATCH && got == sizeof(p) && p.peb == 0xdead, 52);
    CHECK(NtQueryInformationProcess(PROCESS, 199, &p, sizeof(p), &got) == INVALID_INFO_CLASS, 53);
    CHECK(NtQueryInformationProcess(PROCESS, 0, &p, sizeof(p), (u32 *)1) == ACCESS_VIOLATION && p.peb == 0xdead, 54);
    CHECK(NtQueryInformationProcess(123, 0, &p, sizeof(p), &got) == INVALID_HANDLE, 55);
    u64 answer64 = ~0ull;
    CHECK(NtQueryInformationProcess(PROCESS, 7, &answer64, 8, &got) == SUCCESS && answer64 == 0 && got == 8, 56);
    answer64 = ~0ull;
    CHECK(NtQueryInformationProcess(PROCESS, 26, &answer64, 8, &got) == SUCCESS && answer64 == 0, 57);
    u32 answer = 0;
    CHECK(NtQueryInformationProcess(PROCESS, 20, &answer, 4, &got) == SUCCESS && got == 4, 58);
    CHECK(NtQueryInformationProcess(PROCESS, 27, query_buffer, sizeof(query_buffer), &got) == SUCCESS &&
          counted_equal((const Unicode *)query_buffer, W("C:\\probe\\peb-ntdll.exe")), 59);
    answer = 1;
    CHECK(NtSetInformationProcess(PROCESS, 29, &answer, 4) == SUCCESS, 60);
    answer = 0;
    CHECK(NtQueryInformationProcess(PROCESS, 29, &answer, 4, &got) == SUCCESS && answer == 1, 61);
    answer = 0;
    CHECK(NtSetInformationProcess(PROCESS, 29, &answer, 4) == SUCCESS, 62);
    CHECK(NtQueryInformationProcess(PROCESS, 36, &answer, 4, &got) == SUCCESS && answer != 0, 63);
    ThreadBasic t;
    CHECK(NtQueryInformationThread(THREAD, 0, &t, sizeof(t), &got) == SUCCESS && got == sizeof(t) &&
          t.teb == teb_address() && t.pid == pid && t.tid == main_id && t.exit_status == 0x103, 64);
    CHECK(NtQuerySystemInformation(0, query_buffer, 1, &got) == LENGTH_MISMATCH && got == 64, 65);
    CHECK(NtQuerySystemInformation(0, query_buffer, 64, &got) == SUCCESS && got == 64 &&
          dword((u64)query_buffer, 8) == 4096 && byte((u64)query_buffer, 56) == 1, 66);
    CHECK(NtQuerySystemInformation(1, query_buffer, sizeof(query_buffer), &got) == SUCCESS && word((u64)query_buffer, 0) == 9, 67);
    CHECK(NtQuerySystemInformation(2, system_buffer, sizeof(system_buffer), &got) == SUCCESS && got >= 64, 68);
    CHECK(NtQuerySystemInformation(3, query_buffer, sizeof(query_buffer), &got) == SUCCESS && got == 48, 69);
    CHECK(NtQuerySystemInformation(5, system_buffer, sizeof(system_buffer), &got) == SUCCESS && got >= 256 &&
          qword((u64)system_buffer, 0x50) == pid && dword((u64)system_buffer, 4) >= 1, 70);
    CHECK(NtQuerySystemInformation(199, query_buffer, sizeof(query_buffer), &got) == INVALID_INFO_CLASS, 71);
}

static void check_memory(void) {
    u64 size = 17, returned = 0;
    void *base = 0;
    MemoryBasic memory;
    CHECK(NtAllocateVirtualMemory(PROCESS, &base, 0, &size, 0x3000, 4) == SUCCESS &&
          base && ((u64)base % 65536) == 0 && size == 4096, 75);
    *(volatile u32 *)base = 0x5501;
    CHECK(NtQueryVirtualMemory(PROCESS, base, 0, &memory, sizeof(memory), &returned) == SUCCESS &&
          returned == sizeof(memory) && memory.base == (u64)base && memory.region_size == size &&
          memory.state == 0x1000 && memory.protect == 4 && memory.type == 0x20000, 76);
    void *page = (u8 *)base + 7;
    u64 length = 9;
    u32 old = 0;
    CHECK(NtProtectVirtualMemory(PROCESS, &page, &length, 2, &old) == SUCCESS &&
          old == 4 && page == base && length == 4096 && *(volatile u32 *)base == 0x5501, 77);
    CHECK(NtQueryVirtualMemory(PROCESS, base, 0, &memory, sizeof(memory), &returned) == SUCCESS && memory.protect == 2, 78);
    size = 0;
    CHECK(NtFreeVirtualMemory(PROCESS, &base, &size, 0x8000) == SUCCESS, 79);
    CHECK(NtQueryVirtualMemory(PROCESS, base, 0, &memory, sizeof(memory), &returned) == SUCCESS && memory.state == 0x10000, 80);
    base = 0; size = 0;
    CHECK(NtAllocateVirtualMemory(PROCESS, &base, 0, &size, 0x3000, 4) == INVALID_PARAMETER && !base && !size, 81);
    base = (void *)1; size = 4096;
    CHECK(NtAllocateVirtualMemory(PROCESS, &base, 0, &size, 0x3000, 4) == 0xc0000018u && base == (void *)1 && size == 4096, 82);

    base = 0; size = 8192;
    CHECK(NtAllocateVirtualMemory(PROCESS, &base, 0, &size, 0x2000, 4) == SUCCESS && size == 8192, 140);
    CHECK(NtQueryVirtualMemory(PROCESS, base, 0, &memory, sizeof(memory), &returned) == SUCCESS && memory.state == 0x2000, 141);
    page = (u8 *)base + 4096; length = 4096;
    CHECK(NtAllocateVirtualMemory(PROCESS, &page, 0, &length, 0x1000, 4) == SUCCESS && length == 4096 &&
          page == (u8 *)base + 4096, 142);
    *(volatile u32 *)page = 17;
    CHECK(NtFreeVirtualMemory(PROCESS, &page, &length, 0x4000) == SUCCESS, 143);
    CHECK(NtQueryVirtualMemory(PROCESS, page, 0, &memory, sizeof(memory), &returned) == SUCCESS && memory.state == 0x2000, 144);
    size = 0;
    CHECK(NtFreeVirtualMemory(PROCESS, &base, &size, 0x8000) == SUCCESS, 145);
    handle file = CreateFileW(W("C:\\peb-ntdll-map.bin"), 0xc0000000, 3, 0, 2, 0x80, 0);
    CHECK(file != (handle)-1, 146);
    u32 bytes = 0, word = 0x1234;
    CHECK(WriteFile(file, &word, 4, &bytes, 0) && bytes == 4, 147);
    handle mapping = CreateFileMappingW(file, 0, 4, 0, 4096, 0);
    CHECK(mapping, 148);
    void *view = MapViewOfFile(mapping, 4, 0, 0, 0);
    CHECK(view && *(volatile u32 *)view == 0x1234, 149);
    CHECK(NtQueryVirtualMemory(PROCESS, view, 2, query_buffer, sizeof(query_buffer), &returned) == SUCCESS &&
          counted_equal((const Unicode *)query_buffer, W("C:\\peb-ntdll-map.bin")), 150);
    CHECK(UnmapViewOfFile(view) && CloseHandle(mapping) && CloseHandle(file) && DeleteFileW(W("C:\\peb-ntdll-map.bin")), 151);
}

static void check_rtl(void) {
    VersionEx version;
    version.size = 276;
    CHECK(RtlGetVersion(&version) == SUCCESS && version.major == 10 && version.minor == 0 && version.build == 19045 && version.platform == 2, 85);
    version.size = sizeof(version);
    CHECK(RtlGetVersion(&version) == SUCCESS && version.product == 1, 86);
    CHECK(RtlVerifyVersionInfo(&version, 7, 0x49) == SUCCESS, 87);
    version.minor = 1;
    CHECK(RtlVerifyVersionInfo(&version, 3, 0x15) == 0xc0000059u, 152);
    version.sp_major = 1;
    CHECK(RtlVerifyVersionInfo(&version, 0x20, 1ull << 15) == 0xc0000059u &&
          RtlVerifyVersionInfo(&version, 0x10, 1ull << 12) == SUCCESS, 157);
    version.size = 4;
    CHECK(RtlGetVersion(&version) == INVALID_PARAMETER, 88);
    void *header = 0;
    CHECK(RtlPcToFileHeader((const void *)&check_rtl, &header) == (void *)exe_base && header == (void *)exe_base, 89);
    CHECK(RtlNtStatusToDosError(SUCCESS) == 0 && RtlNtStatusToDosError(INVALID_PARAMETER) == 87 &&
          RtlNtStatusToDosError(INVALID_HANDLE) == 6 && RtlNtStatusToDosError(ACCESS_VIOLATION) == 998 &&
          RtlNtStatusToDosError(DLL_NOT_FOUND) == 126 && RtlNtStatusToDosError(LENGTH_MISMATCH) == 24, 90);
    Unicode a, b, owned;
    RtlInitUnicodeString(&a, W("Guest"));
    RtlInitUnicodeString(&b, W("guest"));
    CHECK(a.length == 10 && a.maximum == 12 && RtlCompareUnicodeString(&a, &b, 0) < 0 &&
          RtlEqualUnicodeString(&a, &b, 1) && RtlCompareUnicodeString(&a, &b, 1) == 0, 91);
    CHECK(RtlCreateUnicodeString(&owned, W("Guest")) && owned.buffer != a.buffer && RtlEqualUnicodeString(&a, &owned, 0), 92);
    Ansi ansi;
    RtlInitAnsiString(&ansi, "abc");
    CHECK(ansi.length == 3 && ansi.maximum == 4, 93);
    CHECK(RtlUnicodeStringToAnsiString(&ansi, &owned, 1) == SUCCESS && ansi.length == 5 &&
          ansi.buffer[0] == 'G' && ansi.buffer[4] == 't' && ansi.buffer[5] == 0, 94);
    RtlFreeAnsiString(&ansi); RtlFreeUnicodeString(&owned);
    CHECK(!ansi.buffer && !owned.buffer, 95);
}

static u32 worker(void *unused) {
    (void)unused;
    worker_teb = teb_address();
    u64 id = GetCurrentThreadId();
    ThreadBasic t;
    void *start = 0;
    u32 got = 0;
    CHECK(worker_teb && peb_address() == main_peb && qword(worker_teb, 0x40) == pid &&
          qword(worker_teb, 0x48) == id && id != main_id && qword(worker_teb, 0x58), 100);
    CHECK(NtQueryInformationThread(THREAD, 0, &t, sizeof(t), &got) == SUCCESS &&
          t.teb == worker_teb && t.pid == pid && t.tid == id, 101);
    CHECK(NtQueryInformationThread(THREAD, 9, &start, 8, &got) == SUCCESS && start == (void *)&worker, 102);
    return 73;
}

static void check_events(ReadEvent at, u32 index, u32 kind, u32 reason, u32 tid) {
    const Event *event = at(index);
    CHECK(event && event->kind == kind && event->reason == reason && event->tid == tid &&
          event->pid == pid && event->peb == main_peb, 107 + index);
}

static void check_loader(void) {
    Unicode name;
    RtlInitUnicodeString(&name, W("xenora_peb_dynamic.dll"));
    handle module = 0, lookup = 0;
    void *cell = 0;
    u64 cell_size = 4096;
    CHECK(NtAllocateVirtualMemory(PROCESS, &cell, 0, &cell_size, 0x3000, 4) == SUCCESS, 153);
    SetLoadCell(cell);
    CHECK(LdrLoadDll(0, 0, &name, (handle *)cell) == ACCESS_VIOLATION, 154);
    CHECK(LdrGetDllHandle(0, 0, &name, &lookup) == DLL_NOT_FOUND &&
          find_module(static_base, W("xenora_peb_static.dll"), 2), 155);
    char rollback[4];
    CHECK(GetEnvironmentVariableA("PEB_ROLLBACK_DETACH", rollback, sizeof(rollback)) == 2 &&
          rollback[0] == 'o' && rollback[1] == 'k', 156);
    CHECK(LdrLoadDll(0, 0, &name, &module) == SUCCESS && module, 115);
    dynamic_base = module;
    LdrEntry *entry = find_module(module, W("xenora_peb_dynamic.dll"), 3);
    CHECK(entry && entry->load_count == 1, 116);
    CHECK(!DisableThreadLibraryCalls(module), 135);
    CHECK(LdrGetDllHandle(0, 0, &name, &lookup) == SUCCESS && lookup == module, 117);
    CHECK(LdrAddRefDll(0, module) == SUCCESS, 118);
    CHECK(find_module(module, W("xenora_peb_dynamic.dll"), 3)->load_count == 2, 119);
    Ansi symbol;
    void *address = 0, *header = 0;
    RtlInitAnsiString(&symbol, "DynamicMarker");
    CHECK(LdrGetProcedureAddress(module, &symbol, 0, &address) == SUCCESS && address && ((ReadCount)address)() == 0x51ab, 120);
    CHECK(RtlPcToFileHeader(address, &header) == (void *)module && header == (void *)module, 121);
    void *marker = address;
    RtlInitAnsiString(&symbol, "EventAt");
    CHECK(LdrGetProcedureAddress(module, &symbol, 0, &address) == SUCCESS && address, 122);
    ReadEvent at = (ReadEvent)address;
    RtlInitAnsiString(&symbol, "EventCount");
    CHECK(LdrGetProcedureAddress(module, &symbol, 0, &address) == SUCCESS && address, 123);
    ReadCount count = (ReadCount)address;
    CHECK(count() == 2, 124);
    check_events(at, 0, 1, 1, (u32)main_id);
    check_events(at, 1, 2, 1, (u32)main_id);
    RtlInitAnsiString(&symbol, "NoSuchExport");
    address = (void *)0xdead;
    u32 missing = LdrGetProcedureAddress(module, &symbol, 0, &address);
    CHECK(missing == 0xc000007au && address == (void *)0xdead, 125);
    handle thread = CreateThread(0, 0, worker, 0, 0, &worker_tid);
    CHECK(thread && WaitForSingleObject(thread, INFINITE) == 0 && worker_teb != teb_address() &&
          worker_tid != main_id, 126);
    ThreadBasic terminated;
    void *start = 0;
    u32 returned = 0;
    CHECK(NtQueryInformationThread(thread, 0, &terminated, sizeof(terminated), &returned) == SUCCESS &&
          terminated.exit_status == 73 && terminated.pid == pid && terminated.tid == worker_tid && !terminated.teb, 136);
    CHECK(NtQueryInformationThread(thread, 9, &start, 8, &returned) == SUCCESS && start == (void *)&worker && CloseHandle(thread), 137);
    CHECK(StaticEvents() == 1 && count() == 6, 127);
    check_events(at, 2, 1, 2, worker_tid); check_events(at, 3, 2, 2, worker_tid);
    check_events(at, 4, 1, 3, worker_tid); check_events(at, 5, 2, 3, worker_tid);
    u32 crt_tid = 0;
    thread = _beginthreadex(0, 0, worker, 0, 0, &crt_tid);
    CHECK(thread && WaitForSingleObject(thread, INFINITE) == 0 && CloseHandle(thread) &&
          crt_tid != main_id && crt_tid != worker_tid && StaticEvents() == 1 && count() == 10, 138);
    check_events(at, 6, 1, 2, crt_tid); check_events(at, 7, 2, 2, crt_tid);
    check_events(at, 8, 1, 3, crt_tid); check_events(at, 9, 2, 3, crt_tid);
    CHECK(LdrUnloadDll(module) == SUCCESS && count() == 10 &&
          find_module(module, W("xenora_peb_dynamic.dll"), 3)->load_count == 1, 128);
    CHECK(LoadLibraryW(W("xenora_peb_dynamic.dll")) == module &&
          find_module(module, W("xenora_peb_dynamic.dll"), 3)->load_count == 2 && FreeLibrary(module), 129);
    CHECK(LdrUnloadDll(module) == SUCCESS, 130);
    dynamic_base = 0;
    CHECK(!find_module(module, W("xenora_peb_dynamic.dll"), 2) &&
          !RtlPcToFileHeader(marker, &header) && !header, 131);
    CHECK(LdrUnloadDll(module) == INVALID_HANDLE && LdrUnloadDll((handle)123) == INVALID_HANDLE, 132);
    char outcome[4];
    CHECK(GetEnvironmentVariableA("PEB_DYNAMIC_DETACH", outcome, sizeof(outcome)) == 2 && outcome[0] == 'o' && outcome[1] == 'k', 133);
    CHECK(LdrGetDllHandle(0, 0, &name, &lookup) == DLL_NOT_FOUND, 134);
}

static void (*volatile relocated_probe)(void) = check_peb;
void entry(void) {
    CHECK(relocated_probe == check_peb, 139);
    relocated_probe();
    check_queries();
    check_memory();
    check_rtl();
    check_loader();
    ExitProcess(0);
}
