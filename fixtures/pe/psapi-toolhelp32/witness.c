// SPDX-License-Identifier: GPL-3.0-or-later
//
// Original freestanding witness for the Toolhelp32 snapshot surface and the
// PSAPI process/module/memory queries. The program creates the state the
// queries must describe (a live suspended worker, a private heap with blocks,
// a loaded auxiliary DLL, a file-backed view and private pages), then checks
// every enumeration and every documented failure path from inside the guest.
// Each check exits with its own code, so a failure names the contract that
// broke without depending on text capture.

#include "abi.h"

static volatile u64 worker_ran;
static u8 payload[4096];
static u8 copied[64];
static u16 wide_text[260];
static char narrow_text[260];

static u32 wlen(const u16 *text, u32 capacity) {
    u32 length = 0;
    while (length < capacity && text[length]) ++length;
    return length;
}

static int weq(const u16 *text, const u16 *want) {
    u32 index = 0;
    for (;;) {
        if (text[index] != want[index]) return 0;
        if (!text[index]) return 1;
        ++index;
    }
}

static u32 alen(const char *text) {
    u32 length = 0;
    while (text[length]) ++length;
    return length;
}

static int aendswith(const char *text, const char *suffix) {
    u32 length = alen(text), tail = alen(suffix);
    if (tail > length) return 0;
    for (u32 index = 0; index < tail; ++index) {
        if (text[length - tail + index] != suffix[index]) return 0;
    }
    return 1;
}

static u32 worker(void *parameter) {
    worker_ran = (u64)parameter;
    return 0;
}

static int wide_ends_with(const u16 *text, u32 capacity, const char *suffix) {
    static char converted[260];
    u32 length = wlen(text, capacity);
    if (length >= capacity || length >= sizeof(converted)) return 0;
    for (u32 index = 0; index < length; ++index) {
        converted[index] = (char)(u8)text[index];
    }
    converted[length] = 0;
    return aendswith(converted, suffix);
}

static void check_environment(void) {
    u32 pid = GetCurrentProcessId();
    u32 tid = GetCurrentThreadId();
    CHECK(pid != 0 && tid != 0, 1);
    CHECK(GetCurrentProcess() == PROCESS, 2);
    CHECK(GetProcessHeap() != 0, 3);
}

static void check_thread(handle *thread_out, u32 *thread_id_out) {
    u32 thread_id = 0;
    handle thread = CreateThread(0, 0, worker, (void *)42, CREATE_SUSPENDED, &thread_id);
    CHECK(thread != 0 && thread_id != 0, 10);
    CHECK(thread_id != GetCurrentThreadId(), 11);
    *thread_out = thread;
    *thread_id_out = thread_id;
}

static void check_heaps(handle *heap_out, void **block_out, void **default_block_out,
                        void **big_out) {
    handle heap = HeapCreate(0, 0, 0);
    CHECK(heap != 0, 20);
    void *first = HeapAlloc(heap, 0, 64);
    void *second = HeapAlloc(heap, 0, 128);
    CHECK(first != 0 && second != 0 && second != first, 21);
    CHECK(HeapAlloc(heap, 0, 256) != 0, 22);
    void *default_block = HeapAlloc(GetProcessHeap(), 0, 32);
    CHECK(default_block != 0, 23);
    void *big = HeapAlloc(heap, 0, 0x1200000);
    CHECK(big != 0, 263);
    ((u8 *)first)[0] = 0x5a;
    ((u8 *)first)[63] = 0xa5;
    *heap_out = heap;
    *block_out = first;
    *default_block_out = default_block;
    *big_out = big;
}

static handle check_mapping(void **view_out) {
    for (u32 index = 0; index < sizeof(payload); ++index) {
        payload[index] = (u8)(index * 7u + 3u);
    }
    handle file = CreateFileW(W("C:\\psapi-view.bin"), GENERIC_READ | GENERIC_WRITE, 0, 0,
                              CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0);
    CHECK(file != INVALID_HANDLE_VALUE && file != 0, 30);
    u32 written = 0;
    CHECK(WriteFile(file, payload, sizeof(payload), &written, 0) && written == sizeof(payload), 31);
    handle mapping = CreateFileMappingW(file, 0, PAGE_READWRITE, 0, 0x1000, 0);
    CHECK(mapping != 0 && mapping != INVALID_HANDLE_VALUE, 32);
    void *view = MapViewOfFile(mapping, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, 0x1000);
    CHECK(view != 0, 33);
    CHECK(((u8 *)view)[0] == payload[0] && ((u8 *)view)[4095] == payload[4095], 34);
    ((u8 *)view)[16] = 0x77;
    CHECK(((u8 *)view)[16] == 0x77, 35);
    CHECK(CloseHandle(file), 36);
    *view_out = view;
    return mapping;
}

static void *check_auxiliary(void) {
    void *aux = LoadLibraryW(W("xenora_tpaux.dll"));
    CHECK(aux != 0, 40);
    u32 (*value)(void) = (u32 (*)(void))GetProcAddress(aux, "XenoraTpAuxValue");
    CHECK(value != 0 && value() == 7, 41);
    CHECK(GetModuleHandleW(W("xenora_tpaux.dll")) == aux, 42);
    return aux;
}

static void check_process_list(handle snapshot, u32 pid) {
    static ProcessEntryW entry;
    entry.dwSize = sizeof(entry);
    CHECK(Process32FirstW(snapshot, &entry) == 1, 50);
    CHECK(entry.th32ProcessID == pid, 51);
    CHECK(entry.cntThreads >= 2, 52);
    CHECK(entry.th32ParentProcessID == 0, 53);
    CHECK(entry.pcPriClassBase == 8, 54);
    CHECK(entry.cntUsage == 0, 55);
    CHECK(weq(entry.szExeFile, W("psapi-toolhelp32.exe")), 56);
    CHECK(wlen(entry.szExeFile, 260) == 20, 57);
    CHECK(Process32NextW(snapshot, &entry) == 0, 58);
    CHECK(GetLastError() == ERROR_NO_MORE_FILES, 59);

    static ProcessEntryA narrow;
    narrow.dwSize = sizeof(narrow);
    CHECK(Process32First(snapshot, &narrow) == 1, 60);
    CHECK(narrow.th32ProcessID == pid && narrow.cntThreads >= 2, 61);
    CHECK(alen(narrow.szExeFile) == 20 && narrow.szExeFile[19] == 'e', 62);
    CHECK(Process32Next(snapshot, &narrow) == 0 && GetLastError() == ERROR_NO_MORE_FILES, 63);

    static ProcessEntryW wrong;
    wrong.dwSize = sizeof(wrong) - 1;
    CHECK(Process32FirstW(snapshot, &wrong) == 0, 64);
    CHECK(GetLastError() == ERROR_BAD_LENGTH, 65);
}

static void check_thread_list(handle snapshot, u32 pid, u32 worker_id) {
    static ThreadEntry entry;
    entry.dwSize = sizeof(entry);
    u32 count = 0, own_thread = GetCurrentThreadId();
    int saw_own = 0, saw_worker = 0;
    for (u32 guard = 0; guard < 256; ++guard) {
        u32 more = count == 0 ? Thread32First(snapshot, &entry) : Thread32Next(snapshot, &entry);
        if (!more) {
            CHECK(GetLastError() == ERROR_NO_MORE_FILES, 70);
            break;
        }
        CHECK(entry.dwSize == sizeof(entry), 71);
        CHECK(entry.th32OwnerProcessID == pid, 72);
        CHECK(entry.tpBasePri == 8 && entry.tpDeltaPri == 0, 73);
        if (entry.th32ThreadID == own_thread) saw_own = 1;
        if (entry.th32ThreadID == worker_id) saw_worker = 1;
        ++count;
    }
    CHECK(count >= 2 && saw_own && saw_worker, 74);

    entry.dwSize = 0;
    CHECK(Thread32First(snapshot, &entry) == 0 && GetLastError() == ERROR_BAD_LENGTH, 75);
}

static void check_module_list(handle snapshot, void *exe, void *aux) {
    static ModuleEntryW entry;
    entry.dwSize = sizeof(entry);
    u32 count = 0;
    int saw_exe = 0, saw_aux = 0;
    for (u32 guard = 0; guard < 256; ++guard) {
        u32 more = count == 0 ? Module32FirstW(snapshot, &entry) : Module32NextW(snapshot, &entry);
        if (!more) {
            CHECK(GetLastError() == ERROR_NO_MORE_FILES, 80);
            break;
        }
        CHECK(entry.dwSize == sizeof(entry), 81);
        CHECK(entry.th32ProcessID == GetCurrentProcessId(), 82);
        CHECK(entry.modBaseSize > 0, 83);
        CHECK(entry.hModule == entry.modBaseAddr, 84);
        CHECK(wlen(entry.szModule, 256) < 256 && wlen(entry.szExePath, 260) < 260, 85);
        if (entry.modBaseAddr == (u64)exe) {
            CHECK(weq(entry.szModule, W("psapi-toolhelp32.exe")), 86);
            CHECK(wide_ends_with(entry.szExePath, 260, "psapi-toolhelp32.exe"), 87);
            saw_exe = 1;
        }
        if (entry.modBaseAddr == (u64)aux) {
            CHECK(weq(entry.szModule, W("xenora_tpaux.dll")), 88);
            CHECK(wide_ends_with(entry.szExePath, 260, "xenora_tpaux.dll"), 89);
            saw_aux = 1;
        }
        ++count;
    }
    CHECK(count >= 2 && saw_exe && saw_aux, 90);

    static ModuleEntryA narrow;
    narrow.dwSize = sizeof(narrow);
    CHECK(Module32First(snapshot, &narrow) == 1, 91);
    CHECK(narrow.modBaseAddr == (u64)exe && narrow.modBaseSize > 0, 92);
    CHECK(alen(narrow.szModule) == 20 && aendswith(narrow.szExePath, "psapi-toolhelp32.exe"), 93);
    CHECK(Module32Next(snapshot, &narrow) == 1, 94);
    CHECK(narrow.modBaseAddr == (u64)aux && alen(narrow.szModule) == 16, 95);
    CHECK(Module32Next(snapshot, &narrow) == 0 && GetLastError() == ERROR_NO_MORE_FILES, 96);

    entry.dwSize = 0;
    CHECK(Module32FirstW(snapshot, &entry) == 0 && GetLastError() == ERROR_BAD_LENGTH, 97);
}

static void check_heap_list(handle snapshot, handle private_heap, void *private_block,
                            void *default_block) {
    static HeapList32 list;
    list.dwSize = sizeof(list);
    static HeapEntry32 block;
    block.dwSize = sizeof(block);
    u32 heaps = 0, total_blocks = 0;
    int saw_default = 0, saw_private = 0, saw_private_block = 0, saw_default_block = 0;
    for (u32 guard = 0; guard < 256; ++guard) {
        u32 more = heaps == 0 ? Heap32ListFirst(snapshot, &list) : Heap32ListNext(snapshot, &list);
        if (!more) {
            CHECK(GetLastError() == ERROR_NO_MORE_FILES, 100);
            break;
        }
        CHECK(list.dwSize == sizeof(list), 101);
        CHECK(list.th32ProcessID == GetCurrentProcessId(), 102);
        if (list.th32HeapID == (u64)GetProcessHeap()) {
            CHECK((list.dwFlags & 1u) == 1u, 103);
            saw_default = 1;
        }
        if (list.th32HeapID == (u64)private_heap) {
            CHECK((list.dwFlags & 1u) == 0u, 104);
            saw_private = 1;
        }
        block.dwSize = sizeof(block);
        u32 blocks = 0;
        for (u32 walk = 0; walk < 4096; ++walk) {
            u32 next = blocks == 0 ? Heap32First(&block, GetCurrentProcessId(), list.th32HeapID)
                                   : Heap32Next(&block);
            if (!next) {
                CHECK(GetLastError() == ERROR_NO_MORE_FILES, 105);
                break;
            }
            CHECK(block.dwSize == sizeof(block), 106);
            CHECK(block.th32HeapID == list.th32HeapID, 107);
            CHECK(block.th32ProcessID == GetCurrentProcessId(), 108);
            CHECK(block.dwAddress != 0 && block.dwBlockSize > 0, 109);
            if (block.dwAddress == (u64)private_block) {
                CHECK(block.dwBlockSize >= 64, 110);
                saw_private_block = 1;
            }
            if (block.dwAddress == (u64)default_block) {
                CHECK(block.dwBlockSize >= 32, 111);
                saw_default_block = 1;
            }
            ++blocks;
            ++total_blocks;
        }
        ++heaps;
    }
    CHECK(heaps >= 2 && saw_default && saw_private, 112);
    CHECK(total_blocks >= 2 && saw_private_block && saw_default_block, 113);

    block.dwSize = 0;
    CHECK(Heap32First(&block, GetCurrentProcessId(), private_heap) == 0 &&
              GetLastError() == ERROR_BAD_LENGTH, 114);
    CHECK(Heap32First(&block, 0x9999, private_heap) == 0 &&
              GetLastError() == ERROR_INVALID_PARAMETER, 115);
}

static void check_toolhelp_read(u32 pid, void *block) {
    u64 read = 0;
    CHECK(Toolhelp32ReadProcessMemory(pid, block, copied, 32, &read) == 1, 120);
    CHECK(read == 32, 121);
    u8 *source = (u8 *)block;
    for (u32 index = 0; index < 32; ++index) {
        CHECK(copied[index] == source[index], 122);
    }
    read = 0xdead;
    CHECK(Toolhelp32ReadProcessMemory(pid + 1, block, copied, 8, &read) == 0, 123);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER, 124);
    CHECK(Toolhelp32ReadProcessMemory(pid, (void *)0x10, copied, 8, &read) == 0, 125);
    CHECK(GetLastError() == 299u, 126);
}

static void check_process_queries(u32 pid) {
    u32 needed = 0xdead;
    CHECK(EnumProcesses(0, 0, &needed) == 1, 130);
    CHECK(needed == 0, 131);
    u32 pids[4] = {0xdead, 0xdead, 0xdead, 0xdead};
    CHECK(EnumProcesses(pids, sizeof(pids), &needed) == 1, 132);
    CHECK(needed == 4 && pids[0] == pid && pids[1] == 0xdead, 133);
    needed = 0xdead;
    CHECK(K32EnumProcesses(pids, sizeof(pids), &needed) == 1 && needed == 4 && pids[0] == pid, 134);
}

static void check_module_queries(handle process, void *exe, void *aux) {
    void *modules[16];
    for (u32 index = 0; index < 16; ++index) modules[index] = (void *)0xdead;
    u32 needed = 0;
    CHECK(EnumProcessModules(process, modules, sizeof(modules), &needed) == 1, 140);
    CHECK(needed == 16, 141);
    CHECK(modules[0] == exe && modules[1] == aux, 142);
    needed = 0;
    CHECK(K32EnumProcessModules(process, modules, sizeof(modules), &needed) == 1 &&
              needed == 16 && modules[0] == exe, 143);
    for (u32 index = 0; index < 16; ++index) modules[index] = (void *)0xdead;
    needed = 0;
    CHECK(EnumProcessModules(process, modules, 8, &needed) == 1, 144);
    CHECK(needed == 16 && modules[0] == exe && modules[1] == (void *)0xdead, 145);
    needed = 0xdead;
    CHECK(EnumProcessModulesEx(process, modules, sizeof(modules), &needed, LIST_MODULES_32BIT) == 1,
          146);
    CHECK(needed == 0, 147);
    needed = 0;
    CHECK(EnumProcessModulesEx(process, modules, sizeof(modules), &needed, LIST_MODULES_64BIT) == 1,
          148);
    CHECK(needed == 16 && modules[0] == exe, 149);
    needed = 0;
    CHECK(EnumProcessModulesEx(process, modules, sizeof(modules), &needed, 3) == 1 &&
              needed == 16 && modules[0] == exe, 264);

    static ModuleInfo info;
    CHECK(GetModuleInformation(process, aux, &info, sizeof(info)) == 1, 150);
    CHECK(info.base == aux && info.size > 0, 151);
    CHECK((u64)info.entry >= (u64)aux && (u64)info.entry < (u64)aux + info.size, 152);
    CHECK(K32GetModuleInformation(process, aux, &info, sizeof(info)) == 1 && info.base == aux, 153);
    handle opened = OpenProcess(0x1000, 0, GetCurrentProcessId());
    CHECK(opened != 0, 286);
    CHECK(GetModuleInformation(opened, aux, &info, sizeof(info)) == 1 && info.base == aux, 287);
    CHECK(CloseHandle(opened), 288);

    CHECK(GetModuleBaseNameW(process, aux, wide_text, 260) == 16, 154);
    CHECK(weq(wide_text, W("xenora_tpaux.dll")), 155);
    CHECK(GetModuleBaseNameA(process, aux, narrow_text, 260) == 16, 156);
    CHECK(alen(narrow_text) == 16 && aendswith(narrow_text, "xenora_tpaux.dll"), 157);
    CHECK(GetModuleFileNameExW(process, aux, wide_text, 260) == 19, 158);
    CHECK(weq(wide_text, W("C:\\xenora_tpaux.dll")), 159);
    CHECK(GetModuleFileNameExA(process, aux, narrow_text, 260) == 19, 160);
    CHECK(aendswith(narrow_text, "C:\\xenora_tpaux.dll"), 161);

    // A null module handle names the executable that created the process.
    CHECK(GetModuleBaseNameW(process, 0, wide_text, 260) == 20, 225);
    CHECK(weq(wide_text, W("psapi-toolhelp32.exe")), 226);
    CHECK(GetModuleFileNameExA(process, 0, narrow_text, 260) == 23, 227);
    CHECK(aendswith(narrow_text, "C:\\psapi-toolhelp32.exe"), 228);

    CHECK(GetModuleBaseNameW(process, aux, wide_text, 8) == 7, 162);
    CHECK(wide_text[7] == 0 && wide_text[6] == '_', 163);
    CHECK(GetModuleBaseNameA(process, (void *)0x1234, narrow_text, 260) == 0, 164);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE, 165);
    needed = 0xdead;
    CHECK(EnumProcessModules((handle)0xdead, modules, sizeof(modules), &needed) == 0, 166);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE, 167);
}

static void check_mapped_names(handle process, void *view, void *aux) {
    CHECK(GetMappedFileNameW(process, view, wide_text, 260) > 0, 170);
    CHECK(wide_ends_with(wide_text, 260, "psapi-view.bin"), 171);
    CHECK(GetMappedFileNameA(process, view, narrow_text, 260) > 0, 172);
    CHECK(aendswith(narrow_text, "psapi-view.bin"), 173);
    CHECK(GetMappedFileNameW(process, (void *)((u8 *)aux + 0x1000), wide_text, 260) > 0, 174);
    CHECK(wide_ends_with(wide_text, 260, "xenora_tpaux.dll"), 175);
    CHECK(GetMappedFileNameW(process, (void *)0x10, wide_text, 260) == 0, 176);
    CHECK(GetLastError() == ERROR_FILE_INVALID, 177);
    for (u32 index = 0; index < 8; ++index) wide_text[index] = 0xaaaa;
    CHECK(GetMappedFileNameW(process, view, wide_text, 8) == 8, 178);
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER, 179);
    CHECK(wide_text[7] == 0, 180);
    CHECK(GetProcessImageFileNameW(process, wide_text, 260) > 0, 181);
    CHECK(GetProcessImageFileNameW(process, wide_text, 8) == 0, 289);
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER, 290);
    CHECK(wide_ends_with(wide_text, 260, "psapi-toolhelp32.exe"), 182);
    CHECK(GetProcessImageFileNameA(process, narrow_text, 260) > 0, 183);
    CHECK(aendswith(narrow_text, "psapi-toolhelp32.exe"), 184);
}

static void check_memory_queries(handle process, void *view, void *read_only, void *read_write) {
    static ProcessMemoryCountersEx counters;
    counters.cb = sizeof(counters);
    CHECK(GetProcessMemoryInfo(process, &counters, sizeof(counters)) == 1, 190);
    CHECK(counters.cb == sizeof(counters), 191);
    CHECK(counters.WorkingSetSize > 0 && counters.PeakWorkingSetSize >= counters.WorkingSetSize,
          192);
    CHECK(counters.PrivateUsage > 0 && counters.PagefileUsage > 0, 193);
    CHECK(counters.PrivateUsage >= 0x40000, 271);
    CHECK(counters.PrivateWorkingSetSize == counters.PrivateUsage, 272);
    CHECK(counters.SharedCommitUsage == counters.WorkingSetSize - counters.PrivateUsage, 273);
    CHECK(counters.PeakPagefileUsage >= counters.PagefileUsage, 194);
    CHECK(counters.PageFaultCount == 0, 195);
    CHECK(K32GetProcessMemoryInfo(process, &counters, sizeof(counters)) == 1 &&
              counters.cb == sizeof(counters), 196);
    CHECK(GetProcessMemoryInfo(process, &counters, 0) == 0, 197);
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER, 198);

    static u64 working_set[16];
    CHECK(QueryWorkingSet(process, working_set, sizeof(working_set)) == 0 &&
              GetLastError() == ERROR_BAD_LENGTH, 284);
    CHECK(working_set[0] > 4096, 285);

    static PerformanceInformation performance;
    CHECK(GetPerformanceInfo(&performance, sizeof(performance)) == 1, 200);
    CHECK(performance.cb == sizeof(performance), 201);
    CHECK(performance.PageSize == 4096, 202);
    CHECK(performance.ProcessCount == 1, 203);
    CHECK(performance.ThreadCount >= 2, 204);
    CHECK(performance.HandleCount > 0, 205);
    CHECK(performance.CommitTotal > 0 && performance.CommitTotal <= performance.CommitLimit, 206);
    CHECK(performance.CommitTotal == working_set[0], 274);
    CHECK(GetPerformanceInfo(&performance, 0) == 0 && GetLastError() == ERROR_INSUFFICIENT_BUFFER,
          207);

    static WorkingSetExInformation working[5];
    working[0].VirtualAddress = view;
    working[1].VirtualAddress = read_write;
    working[2].VirtualAddress = read_only;
    working[3].VirtualAddress = (void *)0x10;
    working[4].VirtualAddress = GetModuleHandleW(0);
    CHECK(QueryWorkingSetEx(process, working, sizeof(working)) == 1, 210);
    CHECK((working[0].VirtualAttributes & 1u) == 1u, 211);
    CHECK(((working[0].VirtualAttributes >> 4) & 0x7ffu) == PAGE_READWRITE, 212);
    CHECK(((working[0].VirtualAttributes >> 15) & 1u) == 1u, 213);
    CHECK(((working[1].VirtualAttributes >> 4) & 0x7ffu) == PAGE_READWRITE, 214);
    CHECK(((working[1].VirtualAttributes >> 15) & 1u) == 0u, 215);
    CHECK(((working[2].VirtualAttributes >> 4) & 0x7ffu) == PAGE_READONLY, 216);
    CHECK((working[3].VirtualAttributes & 1u) == 0u, 217);
    CHECK((working[4].VirtualAttributes & 1u) == 1u, 291);
    CHECK(((working[4].VirtualAttributes >> 15) & 1u) == 1u, 292);
    CHECK(QueryWorkingSetEx(process, working, 8) == 0 && GetLastError() == ERROR_BAD_LENGTH, 218);

    CHECK(EmptyWorkingSet(process) == 1, 220);
    u32 needed = 0xdead;
    CHECK(EnumDeviceDrivers(0, 0, &needed) == 1 && needed == 0, 221);
    CHECK(GetDeviceDriverBaseNameA((void *)0x1234, narrow_text, 0) == 0, 222);
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER, 223);
    CHECK(EnumPageFilesA(0, 0) == 1, 224);
}

static void check_flag_scopes(void) {
    static ModuleEntryW module;
    module.dwSize = sizeof(module);
    handle modules32 = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE32, 0);
    CHECK(modules32 != INVALID_HANDLE_VALUE, 265);
    CHECK(Module32FirstW(modules32, &module) == 0, 266);
    CHECK(GetLastError() == ERROR_NO_MORE_FILES, 267);
    CHECK(CloseHandle(modules32), 275);

    static HeapList32 list;
    list.dwSize = sizeof(list);
    static ProcessEntryW process;
    process.dwSize = sizeof(process);
    handle heaps = CreateToolhelp32Snapshot(TH32CS_SNAPHEAPLIST, 0);
    CHECK(heaps != INVALID_HANDLE_VALUE, 268);
    CHECK(Heap32ListFirst(heaps, &list) == 1 &&
              list.th32ProcessID == GetCurrentProcessId(), 269);
    CHECK(Process32FirstW(heaps, &process) == 0, 270);
    CHECK(GetLastError() == ERROR_NO_MORE_FILES, 276);
    CHECK(CloseHandle(heaps), 277);
}

static void check_snapshot_failures(handle snapshot) {
    static ProcessEntryW entry;
    entry.dwSize = sizeof(entry);
    CHECK(CloseHandle(snapshot), 230);
    CHECK(Process32FirstW(snapshot, &entry) == 0, 231);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE, 232);
    static ProcessEntryW foreign_entry;
    foreign_entry.dwSize = sizeof(foreign_entry);
    handle all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, GetCurrentProcessId() + 1);
    CHECK(all != INVALID_HANDLE_VALUE, 279);
    CHECK(Process32FirstW(all, &foreign_entry) == 1 &&
              foreign_entry.th32ProcessID == GetCurrentProcessId(), 280);
    CHECK(CloseHandle(all), 281);
    CHECK(CreateToolhelp32Snapshot(TH32CS_SNAPHEAPLIST, GetCurrentProcessId() + 1) ==
              INVALID_HANDLE_VALUE, 282);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER, 283);
    CHECK(CreateToolhelp32Snapshot(0x40, 0) == INVALID_HANDLE_VALUE, 235);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER, 236);
}

void entry(void) {
    check_environment();
    u32 pid = GetCurrentProcessId();
    handle thread = 0;
    u32 worker_id = 0;
    handle heap = 0;
    void *block = 0;
    void *default_block = 0;
    void *big = 0;
    check_thread(&thread, &worker_id);
    check_heaps(&heap, &block, &default_block, &big);
    void *view = 0;
    handle mapping = check_mapping(&view);
    void *aux = check_auxiliary();
    void *read_write = VirtualAlloc(0, 0x2000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    void *read_only = VirtualAlloc(0, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
    CHECK(read_write != 0 && read_only != 0, 240);
    for (u32 index = 0; index < 0x2000; ++index) ((u8 *)read_write)[index] = (u8)index;
    void *exe = GetModuleHandleW(0);
    handle snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPALL, 0);
    CHECK(exe != 0 && snapshot != INVALID_HANDLE_VALUE, 241);
    check_process_list(snapshot, pid);
    check_thread_list(snapshot, pid, worker_id);
    check_module_list(snapshot, exe, aux);
    check_heap_list(snapshot, heap, block, default_block);
    check_toolhelp_read(pid, block);
    check_process_queries(pid);
    check_module_queries(PROCESS, exe, aux);
    check_mapped_names(PROCESS, view, aux);
    check_memory_queries(PROCESS, view, read_only, read_write);
    check_flag_scopes();
    check_snapshot_failures(snapshot);

    // ResumeThread answers the previous suspend count: one, from
    // CREATE_SUSPENDED.
    CHECK(ResumeThread(thread) == 1, 250);
    CHECK(WaitForSingleObject(thread, INFINITE) == 0, 251);
    CHECK(worker_ran == 42, 252);
    CHECK(CloseHandle(thread), 253);
    CHECK(FreeLibrary(aux), 254);
    CHECK(UnmapViewOfFile(view), 255);
    CHECK(CloseHandle(mapping), 256);
    CHECK(DeleteFileW(W("C:\\psapi-view.bin")), 257);
    CHECK(HeapFree(heap, 0, block), 258);
    CHECK(HeapFree(heap, 0, big), 278);
    CHECK(HeapFree(GetProcessHeap(), 0, default_block), 259);
    CHECK(HeapDestroy(heap), 260);
    CHECK(VirtualFree(read_only, 0, MEM_RELEASE), 261);
    CHECK(VirtualFree(read_write, 0, MEM_RELEASE), 262);
    ExitProcess(0);
}
