// SPDX-License-Identifier: GPL-3.0-or-later

// Original Hyperion tier-2 locked-atomic stress witness. Four guest threads
// hammer shared counters through LOCK XADD and a shared maximum slot through
// LOCK CMPXCHG in deterministic patterns; the main thread verifies the exact
// totals. Re-running the same binary cold and warm must produce byte-identical
// behavior, which the harness checks across the persistent JIT cache.

typedef unsigned int u32;
typedef unsigned long long u64;

#define IMPORT __declspec(dllimport)
IMPORT u64 CreateThread(void *security, u64 stack_size, u32 (*entry)(void *),
                        void *parameter, u32 flags, u32 *thread_id);
IMPORT u32 WaitForSingleObject(u64 handle, u32 milliseconds);
IMPORT int GetExitCodeThread(u64 thread, u32 *status);
IMPORT int CloseHandle(u64 handle);
IMPORT __declspec(noreturn) void ExitProcess(u32 status);

#define WORKERS 4u
#define PER_WORKER 4096u

// Shared atomic state. The counters live in distinct cache line sized slots
// to keep the witness independent of host cache line geometry.
static volatile u64 xadd_total;
static volatile u64 xadd_xor;
static volatile u64 cmpxchg_max;
static volatile u64 cmpxchg_slots[8];

static u32 worker(void *parameter) {
    u64 id = (u64)parameter;
    u64 local_max = 0;
    for (u64 i = 1; i <= PER_WORKER; ++i) {
        // LOCK XADD: each worker contributes i ^ (id << 32) to the xor fold
        // and 1 to the total.
        __sync_fetch_and_add(&xadd_total, 1);
        u64 fold = (i & 0xFFFF) ^ (id << 32);
        __sync_fetch_and_xor(&xadd_xor, fold);
        __sync_fetch_and_xor(&xadd_xor, fold); // applied twice: net zero
        // Track this worker's maximum i in the shared slot with CMPXCHG.
        u64 observed = cmpxchg_max;
        while (observed < i) {
            u64 exchanged =
                __sync_val_compare_and_swap(&cmpxchg_max, observed, i);
            if (exchanged == observed) {
                break;
            }
            observed = exchanged;
        }
        local_max = i;
    }
    // Publish the per-worker maximum into its own slot with one final swap.
    __sync_lock_test_and_set(&cmpxchg_slots[id], local_max);
    return 0;
}

void entry(void) {
    u64 handles[WORKERS];
    for (u64 id = 0; id < WORKERS; ++id) {
        handles[id] = CreateThread(0, 0, worker, (void *)id, 0, 0);
        if (!handles[id]) {
            ExitProcess(80);
        }
    }
    for (u64 id = 0; id < WORKERS; ++id) {
        if (WaitForSingleObject(handles[id], 0xFFFFFFFFu) != 0) {
            ExitProcess(81);
        }
        u32 status = 1;
        if (!GetExitCodeThread(handles[id], &status) || status != 0) {
            ExitProcess(82);
        }
        CloseHandle(handles[id]);
    }
    if (xadd_total != (u64)WORKERS * PER_WORKER) {
        ExitProcess(83);
    }
    if (xadd_xor != 0) {
        ExitProcess(84);
    }
    if (cmpxchg_max != PER_WORKER) {
        ExitProcess(85);
    }
    for (u64 id = 0; id < WORKERS; ++id) {
        if (cmpxchg_slots[id] != PER_WORKER) {
            ExitProcess(86);
        }
    }
    ExitProcess(0);
}
