// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding Win32 APC alertable-wait witness.

typedef unsigned int u32;
typedef unsigned long long u64;

#define IMPORT __declspec(dllimport)
#define WAIT_IO_COMPLETION 0xC0u
#define QUEUE_USER_APC_FLAGS_SPECIAL_USER_APC 1ull

IMPORT void *GetCurrentThread(void);
IMPORT u32 QueueUserAPC(void (*)(u64), void *, u64);
IMPORT u32 QueueUserAPC2(void (*)(u64), void *, u64, u64);
IMPORT u32 SleepEx(u32, u32);
IMPORT void Sleep(u32);
IMPORT void *CreateEventA(void *, u32, u32, const char *);
IMPORT u32 SetEvent(void *);
IMPORT u32 WaitForSingleObjectEx(void *, u32, u32);
IMPORT u32 CloseHandle(void *);
IMPORT __declspec(noreturn) void ExitProcess(u32);
IMPORT u32 NtTestAlert(void);

int _fltused;

static volatile u64 order[16];
static volatile u32 count;

static void note(u64 value) {
    order[count] = value;
    count++;
}

static void fail(u32 status) {
    note(0xfa110000ull | status);
    ExitProcess(status);
}

static void apc_first(u64 data) {
    note(data);
    if (QueueUserAPC((void (*)(u64))0, GetCurrentThread(), 0) != 0) {
        fail(20);
    }
    /* Queueing from inside an APC is safe; delivery remains serialized. */
    extern void apc_second(u64);
    if (QueueUserAPC(apc_second, GetCurrentThread(), 22) != 1) {
        fail(21);
    }
}

static void apc_second(u64 data) {
    note(data);
}

static void apc_third(u64 data) {
    note(data);
}

static void apc_special(u64 data) {
    note(data | 0x50000000ull);
}

void entry(void) {
    if (QueueUserAPC(apc_first, GetCurrentThread(), 11) != 1) {
        fail(1);
    }
    if (SleepEx(0, 1) != WAIT_IO_COMPLETION) {
        fail(2);
    }
    /* Windows drains APCs queued by an APC before the same alertable wait
       returns; recursive delivery is explicit in the Win32 contract. */
    if (count != 2 || order[0] != 11 || order[1] != 22) {
        fail(3);
    }
    if (SleepEx(0, 1) != 0) {
        fail(4);
    }
    if (count != 2) {
        fail(5);
    }

    void *event = CreateEventA(0, 1, 0, 0);
    if (event == 0 || SetEvent(event) != 1) {
        fail(6);
    }
    if (QueueUserAPC(apc_third, GetCurrentThread(), 33) != 1) {
        fail(7);
    }
    /* APC delivery happens before the alertable object wait can return, even
       when the object is already signaled. */
    if (WaitForSingleObjectEx(event, 0, 1) != WAIT_IO_COMPLETION) {
        fail(8);
    }
    if (count != 3 || order[2] != 33) {
        fail(9);
    }
    if (WaitForSingleObjectEx(event, 0, 1) != 0) {
        fail(10);
    }
    CloseHandle(event);

    if (QueueUserAPC(apc_third, GetCurrentThread(), 34) != 1 ||
        QueueUserAPC(apc_third, GetCurrentThread(), 35) != 1) {
        fail(11);
    }
    if (NtTestAlert() != 0) {
        fail(12);
    }
    if (count != 5 || order[3] != 34 || order[4] != 35) {
        fail(13);
    }

    if (QueueUserAPC2(apc_special, GetCurrentThread(), 44,
                      QUEUE_USER_APC_FLAGS_SPECIAL_USER_APC) != 1) {
        fail(14);
    }
    /* A non-alertable yield is enough for the special user APC's safe-boundary
       preemption; ordinary APCs remain alertable-only. */
    Sleep(0);
    if (count != 6 || order[5] != (44 | 0x50000000ull)) {
        fail(15);
    }
    ExitProcess(0);
}
