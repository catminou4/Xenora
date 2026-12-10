// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding SMP threadpool work/timer drain witness.

typedef unsigned int u32;
typedef unsigned long long u64;

#define IMPORT __declspec(dllimport)
#define LANES 4u
#define CREATE_SUSPENDED 4u
#define INFINITE 0xffffffffu
#define WAIT_OBJECT_0 0u
#define TICKS_PER_MILLI 10000ull

IMPORT u32 GetActiveProcessorCount(u32);
IMPORT u32 GetCurrentProcessorNumber(void);
IMPORT u64 SetThreadAffinityMask(void *, u64);
IMPORT void *CreateThreadpoolWork(void (*)(void *, void *, void *), void *, void *);
IMPORT void SubmitThreadpoolWork(void *);
IMPORT void WaitForThreadpoolWorkCallbacks(void *, u32);
IMPORT void CloseThreadpoolWork(void *);
IMPORT void *CreateThreadpoolTimer(void (*)(void *, void *, void *), void *, void *);
IMPORT u32 SetThreadpoolTimerEx(void *, u64 *, u32, u32);
IMPORT void WaitForThreadpoolTimerCallbacks(void *, u32);
IMPORT void CloseThreadpoolTimer(void *);
IMPORT void *CreateThread(void *, u64, u32 (*)(void *), void *, u32, u32 *);
IMPORT u32 ResumeThread(void *);
IMPORT u32 WaitForSingleObject(void *, u32);
IMPORT u32 GetExitCodeThread(void *, u32 *);
IMPORT u32 CloseHandle(void *);
IMPORT __declspec(noreturn) void ExitProcess(u32);

int _fltused;

typedef struct LANE {
    u32 index;
    void *work;
    void *timer;
} LANE;

static LANE lanes[LANES];
static volatile u32 work_seen[LANES];
static volatile u32 timer_seen[LANES];
static volatile u32 work_cpu[LANES];
static volatile u32 timer_cpu[LANES];
static volatile u32 callback_error[LANES];

static void fail(u32 status) {
    ExitProcess(status);
}

static void work_callback(void *instance, void *context, void *work) {
    u32 lane = (u32)(u64)context;
    if (instance == 0 || lane >= LANES || work != lanes[lane].work) {
        if (lane < LANES) {
            callback_error[lane] = 0x60;
        }
        return;
    }
    work_cpu[lane] = GetCurrentProcessorNumber();
    work_seen[lane]++;
}

static void timer_callback(void *instance, void *context, void *timer) {
    u32 lane = (u32)(u64)context;
    if (instance == 0 || lane >= LANES || timer != lanes[lane].timer) {
        if (lane < LANES) {
            callback_error[lane] = 0x61;
        }
        return;
    }
    timer_cpu[lane] = GetCurrentProcessorNumber();
    timer_seen[lane]++;
}

static u32 lane_worker(void *opaque) {
    LANE *lane = (LANE *)opaque;
    WaitForThreadpoolWorkCallbacks(lane->work, 0);
    if (work_seen[lane->index] != 1 || callback_error[lane->index] != 0) {
        return 0x20u + lane->index;
    }
    WaitForThreadpoolTimerCallbacks(lane->timer, 0);
    if (timer_seen[lane->index] != 1 || callback_error[lane->index] != 0) {
        return 0x30u + lane->index;
    }
    return 0;
}

static void put_relative_ms(u64 *filetime, u64 milliseconds) {
    *filetime = 0 - milliseconds * TICKS_PER_MILLI;
}

void entry(void) {
    u32 processors = GetActiveProcessorCount(0);
    void *threads[LANES];
    u32 ids[LANES];
    u64 due;

    for (u32 lane = 0; lane < LANES; lane++) {
        lanes[lane].index = lane;
        lanes[lane].work = CreateThreadpoolWork(work_callback, (void *)(u64)lane, 0);
        lanes[lane].timer = CreateThreadpoolTimer(timer_callback, (void *)(u64)lane, 0);
        if (lanes[lane].work == 0 || lanes[lane].timer == 0) {
            fail(1 + lane);
        }
        SubmitThreadpoolWork(lanes[lane].work);
        put_relative_ms(&due, 1 + lane);
        if (SetThreadpoolTimerEx(lanes[lane].timer, &due, 0, 0) != 0) {
            fail(5 + lane);
        }
        threads[lane] = CreateThread(0, 0, lane_worker, &lanes[lane], CREATE_SUSPENDED, &ids[lane]);
        if (threads[lane] == 0) {
            fail(10 + lane);
        }
        u64 mask = processors >= LANES ? 1ull << lane : 1;
        if (SetThreadAffinityMask(threads[lane], mask) == 0) {
            fail(20 + lane);
        }
        if (ResumeThread(threads[lane]) != 1) {
            fail(30 + lane);
        }
    }

    for (u32 lane = 0; lane < LANES; lane++) {
        if (WaitForSingleObject(threads[lane], INFINITE) != WAIT_OBJECT_0) {
            fail(40 + lane);
        }
        u32 code = 0xff;
        if (GetExitCodeThread(threads[lane], &code) != 1 || code != 0) {
            fail(code == 0xff ? 50 + lane : code);
        }
        CloseHandle(threads[lane]);
        if (work_seen[lane] != 1 || timer_seen[lane] != 1 || callback_error[lane] != 0) {
            fail(60 + lane);
        }
        /* Pool callbacks have no lane ownership: any thread reaching a
           cooperative pump boundary may execute another lane's ready callback.
           The torture contract is exact once-only completion on a valid
           logical processor, not execution on the draining lane. */
        if (work_cpu[lane] >= processors || timer_cpu[lane] >= processors) {
            fail(70 + lane);
        }
        CloseThreadpoolWork(lanes[lane].work);
        CloseThreadpoolTimer(lanes[lane].timer);
    }
    ExitProcess(0);
}
