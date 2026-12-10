/* SPDX-License-Identifier: GPL-3.0-or-later */
#include "abi.h"

typedef struct { u32 kind, reason, tid, pid; u64 peb; } Event;
static Event events[12];
static u32 count;
static u32 rollback_probe;
IMPORT void *TakeLoadCell(void);
static handle module;

EXPORT u32 EventCount(void) { return count; }
EXPORT const Event *EventAt(u32 index) { return index < count ? &events[index] : 0; }
IMPORT handle StaticModule(void);
EXPORT u32 DynamicMarker(void) { return StaticModule() ? 0x51ab : 0; }
static void record(handle base, u32 reason, u32 kind) {
    if (reason == 1 && kind == 1) module = base;
    if (count >= 12 || module != base) return;
    u64 teb = teb_address();
    Event *event = &events[count++];
    event->kind = kind;
    event->reason = reason;
    event->tid = (u32)qword(teb, 0x48);
    event->pid = (u32)qword(teb, 0x40);
    event->peb = peb_address();
}
void TlsCallback(handle base, u32 reason, void *reserved) {
    (void)reserved;
    record(base, reason, 1);
}
int DllMain(handle base, u32 reason, void *reserved) {
    (void)reserved;
    record(base, reason, 2);
    if (reason == 1) {
        /* A caller-owned output cell may disappear during a guest callback.
           Release it through the ordinary VM service to exercise rollback. */
        void *cell = TakeLoadCell();
        if (cell) {
            u64 size = 0;
            if (NtFreeVirtualMemory(PROCESS, &cell, &size, 0x8000) != SUCCESS) return 0;
            rollback_probe = 1;
        }
    }
    if (reason == 0 && rollback_probe && count == 4 && events[2].kind == 1 &&
        events[2].reason == 0 && events[3].kind == 2 && events[3].reason == 0)
        SetEnvironmentVariableA("PEB_ROLLBACK_DETACH", "ok");
    if (reason == 0 && count == 12 && events[10].kind == 1 && events[10].reason == 0 &&
        events[11].kind == 2 && events[11].reason == 0 && events[11].peb == events[0].peb &&
        events[11].tid == events[0].tid && events[11].pid == events[0].pid)
        SetEnvironmentVariableA("PEB_DYNAMIC_DETACH", "ok");
    return 1;
}

/* A real PE TLS directory and callback array, with a one-byte template and
   no compiler-specific runtime dependency. Relocations belong to the PE. */
#pragma section(".tls", read, write)
#pragma section(".tls$ZZZ", read, write)
__declspec(allocate(".tls")) u8 tls_start = 17;
__declspec(allocate(".tls$ZZZ")) u8 tls_end = 0;
u32 _tls_index;
typedef void (*Callback)(handle, u32, void *);
static const Callback callbacks[] = {TlsCallback, 0};
struct TlsDirectory { const void *start, *end; u32 *index; const Callback *callbacks; u32 zero_fill, characteristics; };
_Static_assert(sizeof(struct TlsDirectory) == 40, "IMAGE_TLS_DIRECTORY64");
const struct TlsDirectory _tls_used = {&tls_start, &tls_end, &_tls_index, callbacks, 0, 0};
