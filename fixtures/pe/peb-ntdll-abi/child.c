/* SPDX-License-Identifier: GPL-3.0-or-later */
#include "abi.h"

/* Self-reexecution uses the existing isolated synthetic process model. */
typedef struct { u32 cb; u8 rest[100]; } StartupInfo;
typedef struct { handle process, thread; u32 pid, tid; } ProcessInfo;
IMPORT int CreateProcessW(const u16 *, u16 *, void *, void *, int, u32, void *, const u16 *, StartupInfo *, ProcessInfo *);
IMPORT int GetExitCodeProcess(handle, u32 *);
IMPORT void Sleep(u32);
static StartupInfo startup = {104, {0}};
static u16 child_line[] = L"peb-child.exe child";
static u8 records[8192];

static int contains_process(u32 pid, u32 parent) {
    u32 size = 0;
    CHECK(NtQuerySystemInformation(5, records, sizeof(records), &size) == SUCCESS && size >= 256, 202);
    for (u32 offset = 0;;) {
        CHECK(offset <= size - 256, 203);
        u64 record = (u64)(records + offset);
        if (qword(record, 0x50) == pid && qword(record, 0x58) == parent && dword(record, 4))
            return 1;
        u32 next = dword(record, 0);
        if (!next) return 0;
        CHECK(next >= 256 && next <= size - offset, 204);
        offset += next;
    }
}
static int env_value(u64 peb, const u16 *wanted) {
    const u16 *env = (const u16 *)qword(qword(peb, 0x20), 0x80);
    if (!env) return 0;
    for (u32 i = 0; i < 1024 && env[i];) {
        if (wide_equal_folded(env + i, wanted)) return 1;
        while (i < 1024 && env[i]) ++i;
        ++i;
    }
    return 0;
}
void entry(void) {
    u64 peb = peb_address(), teb = teb_address();
    u32 pid = GetCurrentProcessId(), tid = GetCurrentThreadId(), returned = 0;
    ProcessBasic p;
    CHECK(peb && teb && qword(teb, 0x40) == pid && qword(teb, 0x48) == tid &&
          NtQueryInformationProcess(PROCESS, 0, &p, sizeof(p), &returned) == SUCCESS &&
          returned == sizeof(p) && p.peb == peb && p.pid == pid, 200);
    u64 ldr = qword(peb, 0x18);
    Link *head = (Link *)(ldr + 0x10), *memory_head = (Link *)(ldr + 0x20), *init_head = (Link *)(ldr + 0x30);
    CHECK(head->next != head && head->next->next == head && head->previous == head->next &&
          memory_head->next != memory_head && memory_head->next->next == memory_head &&
          init_head->next == init_head && init_head->previous == init_head, 201);
    LdrEntry *image = (LdrEntry *)head->next;
    CHECK(counted_equal(&image->base_name, W("peb-child.exe")) && image->base == qword(peb, 0x10), 215);
    if (wide_equal_folded(GetCommandLineW(), W("peb-child.exe child"))) {
        CHECK(pid != 0x4100 && p.parent == 0x4100 && env_value(peb, W("PEB_ISOLATION=parent")), 205);
        CHECK(SetEnvironmentVariableA("PEB_ISOLATION", "child") && env_value(peb, W("PEB_ISOLATION=child")), 206);
        Sleep(20);
        ExitProcess(42);
    }
    CHECK(pid == 0x4100 && p.parent == 0 && wide_equal_folded(GetCommandLineW(), W("peb-child.exe parent")), 207);
    CHECK(SetEnvironmentVariableA("PEB_ISOLATION", "parent") && env_value(peb, W("PEB_ISOLATION=parent")), 208);
    ProcessInfo child;
    CHECK(CreateProcessW(W("peb-child.exe"), child_line, 0, 0, 0, 0, 0, 0, &startup, &child) &&
          child.pid != pid && child.tid != tid, 209);
    CHECK(contains_process(pid, 0) && contains_process(child.pid, pid), 210);
    CHECK(WaitForSingleObject(child.process, INFINITE) == 0, 211);
    u32 code = 0;
    CHECK(GetExitCodeProcess(child.process, &code) && code == 42 && !contains_process(child.pid, pid), 212);
    CHECK(CloseHandle(child.thread) && CloseHandle(child.process), 213);
    CHECK(peb_address() == peb && env_value(peb, W("PEB_ISOLATION=parent")) &&
          !env_value(peb, W("PEB_ISOLATION=child")), 214);
    ExitProcess(0);
}
