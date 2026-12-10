// SPDX-License-Identifier: GPL-3.0-or-later
//
// Original freestanding Win32 thread-pool environment, cleanup-group,
// callback-instance and cooperative-scheduling witness.

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef int i32;
typedef unsigned long long u64;
typedef unsigned long long usize;

#define IMPORT __declspec(dllimport)
#define NOINLINE __declspec(noinline)
#define WAIT_OBJECT_0 0u
#define WAIT_TIMEOUT 258u
#define TICKS_PER_MILLI 10000ull
#define ERROR_INVALID_PARAMETER 87u
#define TP_VERSION 3u
#define TP_SIZE 72u
#define TP_HIGH 0u
#define TP_NORMAL 1u

typedef struct TP_ENV_V3 {
    u32 version;
    u32 pad0;
    void *pool;
    void *cleanup_group;
    void (*cleanup_cancel)(void *, void *);
    void *race_dll;
    void *activation_context;
    void (*finalization_callback)(void *, void *);
    u64 flags_long;
    u32 priority;
    u32 size;
} TP_ENV_V3;

IMPORT void *CreateThreadpool(void *);
IMPORT void CloseThreadpool(void *);
IMPORT void SetThreadpoolThreadMaximum(void *, u32);
IMPORT u32 SetThreadpoolThreadMinimum(void *, u32);
IMPORT void *CreateThreadpoolCleanupGroup(void);
IMPORT void CloseThreadpoolCleanupGroup(void *);
IMPORT void CloseThreadpoolCleanupGroupMembers(void *, u32, void *);
IMPORT u32 TrySubmitThreadpoolCallback(void (*)(void *, void *), void *, void *);
IMPORT void *CreateThreadpoolWork(void (*)(void *, void *, void *), void *, void *);
IMPORT void SubmitThreadpoolWork(void *);
IMPORT void WaitForThreadpoolWorkCallbacks(void *, u32);
IMPORT void CloseThreadpoolWork(void *);
IMPORT void *CreateThreadpoolTimer(void (*)(void *, void *, void *), void *, void *);
IMPORT u32 IsThreadpoolTimerSet(void *);
IMPORT u32 SetThreadpoolTimerEx(void *, u64 *, u32, u32);
IMPORT void CloseThreadpoolTimer(void *);
IMPORT void *CreateThreadpoolWait(void (*)(void *, void *, void *, u32), void *, void *);
IMPORT u32 SetThreadpoolWaitEx(void *, void *, u64 *, void *);
IMPORT void CloseThreadpoolWait(void *);
IMPORT u32 CallbackMayRunLong(void *);
IMPORT void DisassociateCurrentThreadFromCallback(void *);
IMPORT void SetEventWhenCallbackReturns(void *, void *);
IMPORT void ReleaseMutexWhenCallbackReturns(void *, void *);
IMPORT void ReleaseSemaphoreWhenCallbackReturns(void *, void *, u32);
IMPORT void LeaveCriticalSectionWhenCallbackReturns(void *, void *);
IMPORT void FreeLibraryWhenCallbackReturns(void *, void *);
IMPORT void *CreateEventA(void *, u32, u32, const char *);
IMPORT u32 SetEvent(void *);
IMPORT void *CreateMutexA(void *, u32, const char *);
IMPORT void *CreateSemaphoreA(void *, i32, i32, const char *);
IMPORT void InitializeCriticalSection(void *);
IMPORT void EnterCriticalSection(void *);
IMPORT void LeaveCriticalSection(void *);
IMPORT void DeleteCriticalSection(void *);
IMPORT u32 WaitForSingleObject(void *, u32);
IMPORT void *CreateThread(void *, u64, u32 (*)(void *), void *, u32, void *);
IMPORT void Sleep(u32);
IMPORT void *LoadLibraryA(const char *);
IMPORT u32 FreeLibrary(void *);
IMPORT void *GetModuleHandleA(const char *);
IMPORT u32 CloseHandle(void *);
IMPORT u32 GetLastError(void);
IMPORT void SetLastError(u32);
IMPORT __declspec(noreturn) void ExitProcess(u32);

int _fltused;

#pragma section(".tpstate", read, write)
__declspec(allocate(".tpstate")) static volatile u64 gate[160] = {0x54505633u, 0};


/* These six operations are inline helpers in the public Windows headers, not
   kernel32 exports. Keep them in the witness so the imported surface matches
   the real Win32 contract while still exercising the documented V3 layout. */
static void InitializeThreadpoolEnvironment(TP_ENV_V3 *environment) {
    u64 *words = (u64 *)environment;
    for (u32 index = 0; index < 9; index++) {
        words[index] = 0;
    }
    environment->version = TP_VERSION;
    environment->priority = TP_NORMAL;
    environment->size = TP_SIZE;
}

static void DestroyThreadpoolEnvironment(TP_ENV_V3 *environment) {
    (void)environment;
}

static void SetThreadpoolCallbackPool(TP_ENV_V3 *environment, void *pool) {
    environment->pool = pool;
}

static void SetThreadpoolCallbackCleanupGroup(TP_ENV_V3 *environment, void *group,
                                               void (*cancel)(void *, void *)) {
    environment->cleanup_group = group;
    environment->cleanup_cancel = cancel;
}

static void SetThreadpoolCallbackPriority(TP_ENV_V3 *environment, u32 priority) {
    environment->priority = priority;
}

static void SetThreadpoolCallbackRunsLong(TP_ENV_V3 *environment) {
    environment->flags_long |= 1;
}

typedef struct CRITBOX {
    u64 opaque[8];
} CRITBOX;

static void note(u64 value) {
    u64 count = gate[1];
    if (count >= 140) {
        ExitProcess(98);
    }
    gate[2 + count] = value;
    gate[1] = count + 1;
}

static void fail(u32 status) {
    note(0xfa110000u | status);
    ExitProcess(status);
}

static void need(u32 condition, u32 status) {
    if (!condition) {
        fail(status);
    }
}

static volatile void *simple_instance;
static volatile void *finalizer_instance;
static volatile void *timer_instance;
static volatile void *wait_instance;
static volatile u64 simple_seen;
static volatile u64 finalizer_seen;
static volatile u64 timer_seen;
static volatile u64 wait_seen;
static volatile u64 cancel_seen;
static volatile u64 cancel_context_sum;
static volatile u64 unload_cancel_seen;
static volatile u64 active_started;
static volatile u64 active_finished;
static volatile void *active_never;
static volatile void *worker_release;
static volatile void *event_simple;
static volatile void *event_timer_done;
static volatile void *event_wait_done;
static volatile void *mutex_final;
static volatile void *semaphore_final;
static volatile void *module_to_unload;
static CRITBOX critical_final;

static void cleanup_cancel_callback(void *object_context, void *cleanup_context) {
    cancel_seen++;
    cancel_context_sum += (u64)object_context;
    cancel_context_sum += (u64)cleanup_context;
    if (object_context == (void *)0xac71) {
        need(active_finished == 1, 143);
    }
    note(0xc1ea4000u + cancel_seen);
}

static void simple_callback(void *instance, void *context) {
    need(context == (void *)0x51a011e, 11);
    need(instance != 0, 12);
    simple_instance = instance;
    need(CallbackMayRunLong(instance) != 0, 13);
    DisassociateCurrentThreadFromCallback(instance);
    SetEventWhenCallbackReturns(instance, (void *)event_simple);
    simple_seen++;
    note(0x51a1);
}

static void finalizer_callback(void *instance, void *context, void *work) {
    need(work != 0, 21);
    need(context == (void *)0xf1a11212, 22);
    need(instance != 0, 23);
    finalizer_instance = instance;
    /* The owning thread is already inside the object wait that let this
       callback advance. Create the mutex owned here rather than nesting a
       second object wait on that same thread. */
    mutex_final = CreateMutexA(0, 1, 0);
    need(mutex_final != 0, 24);
    EnterCriticalSection(&critical_final);
    ReleaseMutexWhenCallbackReturns(instance, (void *)mutex_final);
    ReleaseSemaphoreWhenCallbackReturns(instance, (void *)semaphore_final, 1);
    LeaveCriticalSectionWhenCallbackReturns(instance, &critical_final);
    finalizer_seen++;
    note(0xf1a1);
}

static void timer_callback(void *instance, void *context, void *timer) {
    need(timer != 0, 31);
    need(context == (void *)0x712e1234, 32);
    need(instance != 0, 33);
    timer_instance = instance;
    SetEventWhenCallbackReturns(instance, (void *)event_timer_done);
    timer_seen++;
    note(0x713e12);
}

static void wait_callback(void *instance, void *context, void *wait, u32 wait_result) {
    need(wait != 0, 41);
    need(context == (void *)0x7a171234, 42);
    need(wait_result == WAIT_OBJECT_0, 43);
    need(instance != 0, 44);
    wait_instance = instance;
    SetEventWhenCallbackReturns(instance, (void *)event_wait_done);
    wait_seen++;
    note(0x7a17);
}

static void timeout_wait_callback(void *instance, void *context, void *wait, u32 wait_result) {
    need(instance != 0, 121);
    need(context == (void *)0x7a171235, 122);
    need(wait != 0, 123);
    need(wait_result == WAIT_TIMEOUT, 124);
    SetEventWhenCallbackReturns(instance, (void *)event_wait_done);
    note(0x7a18);
}

static void drain_once_callback(void *instance, void *context, void *work) {
    (void)instance;
    need(work != 0, 126);
    need(context == (void *)0xd4a1, 127);
    simple_seen++;
}

static void drain_timer_callback(void *instance, void *context, void *timer) {
    (void)instance;
    need(timer != 0, 134);
    need(context == (void *)0xd4a2, 135);
    simple_seen++;
}

static void active_group_callback(void *instance, void *context, void *work) {
    need(instance != 0, 144);
    need(context == (void *)0xac71, 145);
    need(work != 0, 146);
    /* Object-level waits may be released here, but the cleanup group must keep
       this running callback associated until it returns. */
    DisassociateCurrentThreadFromCallback(instance);
    active_started = 1;
    need(WaitForSingleObject((void *)active_never, 20) == WAIT_TIMEOUT, 147);
    active_finished = 1;
}

static u32 active_worker(void *parameter) {
    need(parameter == (void *)0xac70, 148);
    /* Reaching this object wait gives the cooperative scheduler a service
       boundary on the worker thread, where the submitted callback is injected. */
    WaitForSingleObject((void *)worker_release, 2000);
    return 0;
}

static void unload_callback(void *instance, void *context) {
    need(context == (void *)0x4f12345, 51);
    need(instance != 0, 52);
    need(module_to_unload != 0, 53);
    FreeLibraryWhenCallbackReturns(instance, (void *)module_to_unload);
    SetEventWhenCallbackReturns(instance, (void *)event_simple);
    unload_cancel_seen++;
    note(0xffee11);
}

static void canceled_work_callback(void *instance, void *context, void *work) {
    (void)instance;
    (void)context;
    (void)work;
    fail(61);
}

static void canceled_simple_callback(void *instance, void *context) {
    (void)instance;
    (void)context;
    fail(62);
}

static void initialize_environment(TP_ENV_V3 *environment) {
    InitializeThreadpoolEnvironment(environment);
    need(environment->version == TP_VERSION, 71);
    need(environment->size == TP_SIZE, 72);
    need(environment->priority == TP_NORMAL, 73);
}

static void put_filetime_relative_100ns(u64 *address, u64 ticks) {
    u64 value = 0 - ticks;
    *address = value;
}

void entry(void) {
    TP_ENV_V3 environment;
    TP_ENV_V3 cancel_environment;
    initialize_environment(&environment);

    /* Pool metadata and validation. */
    void *pool = CreateThreadpool(0);
    need(pool != 0, 1);
    SetThreadpoolThreadMaximum(pool, 4);
    need(SetThreadpoolThreadMinimum(pool, 1) != 0, 2);
    need(SetThreadpoolThreadMinimum(pool, 5) == 0, 3);
    SetThreadpoolCallbackPool(&environment, pool);
    SetThreadpoolCallbackPriority(&environment, TP_HIGH);
    need(environment.priority == TP_HIGH, 4);
    SetThreadpoolCallbackRunsLong(&environment);
    need((environment.flags_long & 1) != 0, 5);

    void *group = CreateThreadpoolCleanupGroup();
    need(group != 0, 6);
    SetThreadpoolCallbackCleanupGroup(&environment, group, cleanup_cancel_callback);

    /* A one-shot callback advances while the caller is blocked in an object wait. */
    event_simple = CreateEventA(0, 1, 0, 0);
    need(event_simple != 0, 7);
    need(TrySubmitThreadpoolCallback(simple_callback, (void *)0x51a011e, &environment) != 0, 8);
    need(WaitForSingleObject((void *)event_simple, 5000) == WAIT_OBJECT_0, 9);
    need(simple_seen == 1, 10);
    need(simple_instance != 0, 14);
    SetLastError(0);
    need(CallbackMayRunLong((void *)simple_instance) == 0, 15);

    /* Mutex, semaphore and critical-section return finalizers. */
    mutex_final = 0;
    semaphore_final = CreateSemaphoreA(0, 0, 2, 0);
    need(semaphore_final != 0, 16);
    InitializeCriticalSection(&critical_final);
    void *work = CreateThreadpoolWork(finalizer_callback, (void *)0xf1a11212, &environment);
    need(work != 0, 17);
    SubmitThreadpoolWork(work);
    need(WaitForSingleObject((void *)semaphore_final, 5000) == WAIT_OBJECT_0, 18);
    need(finalizer_seen == 1, 19);
    need(finalizer_instance != 0, 47);
    need(WaitForSingleObject((void *)mutex_final, 0) == WAIT_OBJECT_0, 20);
    WaitForThreadpoolWorkCallbacks(work, 0);
    CloseThreadpoolWork(work);

    /* TimerEx state and cooperative timer execution. */
    event_timer_done = CreateEventA(0, 1, 0, 0);
    need(event_timer_done != 0, 25);
    void *timer = CreateThreadpoolTimer(timer_callback, (void *)0x712e1234, &environment);
    need(timer != 0, 26);
    need(IsThreadpoolTimerSet(timer) == 0, 27);
    u64 due = 0;
    put_filetime_relative_100ns(&due, 1);
    need(SetThreadpoolTimerEx(timer, &due, 0, 0) == 0, 28);
    need(IsThreadpoolTimerSet(timer) != 0, 29);
    need(WaitForSingleObject((void *)event_timer_done, 5000) == WAIT_OBJECT_0, 30);
    need(timer_seen == 1, 34);
    need(timer_instance != 0, 48);
    need(SetThreadpoolTimerEx(timer, 0, 0, 0) == 0, 35);
    need(IsThreadpoolTimerSet(timer) == 0, 36);
    CloseThreadpoolTimer(timer);

    /* Ex forms report TRUE when they recall a still-pending callback. */
    timer = CreateThreadpoolTimer(timer_callback, (void *)0x712e1234, &environment);
    need(timer != 0, 110);
    put_filetime_relative_100ns(&due, 50 * TICKS_PER_MILLI);
    need(SetThreadpoolTimerEx(timer, &due, 0, 0) == 0, 111);
    need(SetThreadpoolTimerEx(timer, 0, 0, 0) != 0, 112);
    CloseThreadpoolTimer(timer);

    /* WaitEx observes a signaled event through the cooperative scheduler. */
    void *wait_source = CreateEventA(0, 1, 0, 0);
    event_wait_done = CreateEventA(0, 1, 0, 0);
    need(wait_source != 0 && event_wait_done != 0, 37);
    void *wait = CreateThreadpoolWait(wait_callback, (void *)0x7a171234, &environment);
    need(wait != 0, 38);
    need(SetThreadpoolWaitEx(wait, wait_source, 0, 0) == 0, 39);
    need(SetEvent(wait_source) != 0, 40);
    need(WaitForSingleObject((void *)event_wait_done, 5000) == WAIT_OBJECT_0, 45);
    need(wait_seen == 1, 46);
    need(wait_instance != 0, 49);
    CloseThreadpoolWait(wait);
    CloseHandle(wait_source);

    /* A finite WaitEx deadline is fixed when the wait is armed and yields
       WAIT_TIMEOUT, rather than being re-extended by every scheduler poll. */
    wait_source = CreateEventA(0, 1, 0, 0);
    CloseHandle((void *)event_wait_done);
    event_wait_done = CreateEventA(0, 1, 0, 0);
    need(wait_source != 0 && event_wait_done != 0, 120);
    wait = CreateThreadpoolWait(timeout_wait_callback, (void *)0x7a171235, &environment);
    need(wait != 0, 125);
    put_filetime_relative_100ns(&due, TICKS_PER_MILLI);
    need(SetThreadpoolWaitEx(wait, wait_source, &due, 0) == 0, 128);
    need(WaitForSingleObject((void *)event_wait_done, 5000) == WAIT_OBJECT_0, 129);
    CloseThreadpoolWait(wait);
    CloseHandle(wait_source);

    /* FreeLibraryWhenCallbackReturns releases the runtime-loaded module. */
    module_to_unload = LoadLibraryA("xenora_tpunload.dll");
    need(module_to_unload != 0, 54);
    need(GetModuleHandleA("xenora_tpunload.dll") == module_to_unload, 55);
    /* Use a fresh manual-reset event; the first simple-test event is left signaled. */
    CloseHandle((void *)event_simple);
    event_simple = CreateEventA(0, 1, 0, 0);
    need(event_simple != 0, 59);
    need(TrySubmitThreadpoolCallback(unload_callback, (void *)0x4f12345, &environment) != 0, 60);
    need(WaitForSingleObject((void *)event_simple, 5000) == WAIT_OBJECT_0, 63);
    need(unload_cancel_seen == 1, 64);
    need(GetModuleHandleA("xenora_tpunload.dll") == 0, 65);

    /* Non-cancelling close-members drains a queued member before returning. */
    void *drain_group = CreateThreadpoolCleanupGroup();
    need(drain_group != 0, 130);
    SetThreadpoolCallbackCleanupGroup(&environment, drain_group, cleanup_cancel_callback);
    void *drain_work = CreateThreadpoolWork(drain_once_callback, (void *)0xd4a1, &environment);
    need(drain_work != 0, 131);
    u64 drain_before = simple_seen;
    u64 cleanup_before = cancel_seen;
    SubmitThreadpoolWork(drain_work);
    CloseThreadpoolCleanupGroupMembers(drain_group, 0, 0);
    need(simple_seen == drain_before + 1, 132);
    /* Even though the work callback executed, the explicit work object is
       still a current member and receives its cleanup destructor callback. */
    need(cancel_seen == cleanup_before + 1, 133);
    CloseThreadpoolCleanupGroup(drain_group);

    /* The same non-cancelling close waits for a member timer whose deadline
       has not matured yet. The service must remain blocked until the timer is
       injected and completes; returning early makes this count check fail. */
    void *drain_timer_group = CreateThreadpoolCleanupGroup();
    need(drain_timer_group != 0, 136);
    SetThreadpoolCallbackCleanupGroup(&environment, drain_timer_group, cleanup_cancel_callback);
    void *drain_timer = CreateThreadpoolTimer(drain_timer_callback, (void *)0xd4a2, &environment);
    need(drain_timer != 0, 137);
    put_filetime_relative_100ns(&due, TICKS_PER_MILLI);
    need(SetThreadpoolTimerEx(drain_timer, &due, 0, 0) == 0, 138);
    drain_before = simple_seen;
    cleanup_before = cancel_seen;
    CloseThreadpoolCleanupGroupMembers(drain_timer_group, 0, 0);
    need(simple_seen == drain_before + 1, 139);
    need(cancel_seen == cleanup_before + 1, 140);
    /* This probe is intentionally invalid Windows usage after member release:
       Xenora must fail the stale handle cleanly rather than retain it. */
    SetLastError(0);
    need(IsThreadpoolTimerSet(drain_timer) == 0, 141);
    need(GetLastError() == ERROR_INVALID_PARAMETER, 142);
    CloseThreadpoolCleanupGroup(drain_timer_group);

    /* A running disassociated callback remains cleanup-group work until it
       returns. The main thread spins without a service boundary, so the worker
       thread is the one that reaches a wait and receives the injected callback. */
    void *active_group = CreateThreadpoolCleanupGroup();
    need(active_group != 0, 149);
    SetThreadpoolCallbackCleanupGroup(&environment, active_group, cleanup_cancel_callback);
    active_never = CreateEventA(0, 1, 0, 0);
    worker_release = CreateEventA(0, 1, 0, 0);
    void *active_work = CreateThreadpoolWork(active_group_callback, (void *)0xac71, &environment);
    need(active_never != 0 && worker_release != 0 && active_work != 0, 150);
    active_started = 0;
    active_finished = 0;
    SubmitThreadpoolWork(active_work);
    void *worker = CreateThread(0, 0, active_worker, (void *)0xac70, 0, 0);
    need(worker != 0, 151);
    while (active_started == 0) {
    }
    CloseThreadpoolCleanupGroupMembers(active_group, 0, 0);
    need(active_finished == 1, 152);
    CloseThreadpoolCleanupGroup(active_group);
    need(SetEvent((void *)worker_release) != 0, 153);
    need(WaitForSingleObject(worker, 5000) == WAIT_OBJECT_0, 154);
    CloseHandle(worker);
    CloseHandle((void *)worker_release);
    CloseHandle((void *)active_never);

    /* Cleanup-group cancellation is deterministic and invokes the cancel callback. */
    initialize_environment(&cancel_environment);
    void *cancel_group = CreateThreadpoolCleanupGroup();
    need(cancel_group != 0, 80);
    SetThreadpoolCallbackCleanupGroup(&cancel_environment, cancel_group, cleanup_cancel_callback);
    void *cancel_work = CreateThreadpoolWork(canceled_work_callback, (void *)0x1000, &cancel_environment);
    need(cancel_work != 0, 81);
    SubmitThreadpoolWork(cancel_work);
    need(TrySubmitThreadpoolCallback(canceled_simple_callback, (void *)0x2000, &cancel_environment) != 0, 82);
    u64 before = cancel_seen;
    CloseThreadpoolCleanupGroupMembers(cancel_group, 1, (void *)0x3000);
    need(cancel_seen == before + 2, 83);
    need(cancel_context_sum != 0, 84);
    CloseThreadpoolCleanupGroup(cancel_group);

    /* Negative and idempotence-adjacent cases must not fault the guest. */
    SetLastError(0);
    need(TrySubmitThreadpoolCallback(0, 0, &environment) == 0, 90);
    need(GetLastError() == ERROR_INVALID_PARAMETER, 91);
    need(CreateThreadpoolWork(0, 0, &environment) == 0, 92);
    need(CallbackMayRunLong(0) == 0, 93);
    SetEventWhenCallbackReturns(0, (void *)event_simple);
    need(CreateThreadpool((void *)1) == 0, 95);
    TP_ENV_V3 malformed_environment = environment;
    malformed_environment.size = TP_SIZE - 4;
    SetLastError(0);
    need(CreateThreadpoolWork(finalizer_callback, 0, &malformed_environment) == 0, 96);
    need(GetLastError() == ERROR_INVALID_PARAMETER, 97);
    need(TrySubmitThreadpoolCallback(simple_callback, 0, &malformed_environment) == 0, 98);
    SetLastError(0);
    need(SetThreadpoolWaitEx(0, 0, 0, (void *)1) == 0, 99);
    need(GetLastError() == ERROR_INVALID_PARAMETER, 100);
    DestroyThreadpoolEnvironment(&environment);
    need(environment.size == TP_SIZE, 94);
    CloseThreadpoolCleanupGroup(group);
    CloseThreadpool(pool);
    CloseThreadpool(pool);

    CloseHandle((void *)event_simple);
    CloseHandle((void *)event_timer_done);
    CloseHandle((void *)event_wait_done);
    CloseHandle((void *)mutex_final);
    CloseHandle((void *)semaphore_final);
    DeleteCriticalSection(&critical_final);
    note(0xd04e);
    ExitProcess(0);
}
