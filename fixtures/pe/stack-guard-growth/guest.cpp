// SPDX-License-Identifier: GPL-3.0-or-later

// Freestanding AMD64 guest using the public Win64 thread and memory-query ABI.
#include <stdint.h>
#include <stddef.h>

using Handle = void *;
using ThreadStart = uint32_t (*)(void *);

struct MemoryInfo {
    const void *base;
    const void *allocation_base;
    uint32_t allocation_protect;
    uint16_t partition_id;
    uint64_t region_size;
    uint32_t state;
    uint32_t protect;
    uint32_t type;
};
static_assert(sizeof(MemoryInfo) == 48);
static_assert(offsetof(MemoryInfo, region_size) == 24);
static_assert(offsetof(MemoryInfo, state) == 32);
static_assert(offsetof(MemoryInfo, protect) == 36);
static_assert(offsetof(MemoryInfo, type) == 40);

extern "C" {
__declspec(dllimport) uint64_t VirtualQuery(const void *, MemoryInfo *, uint64_t);
__declspec(dllimport) void *VirtualAlloc(void *, uint64_t, uint32_t, uint32_t);
__declspec(dllimport) void *AddVectoredExceptionHandler(uint32_t, void *);
__declspec(dllimport) uint32_t RemoveVectoredExceptionHandler(void *);
__declspec(dllimport) int SetThreadStackGuarantee(uint32_t *);
__declspec(dllimport) int _resetstkoflw();
__declspec(dllimport) Handle CreateThread(void *, uint64_t, ThreadStart, void *, uint32_t, uint32_t *);
__declspec(dllimport) uint32_t WaitForSingleObject(Handle, uint32_t);
__declspec(dllimport) int GetExitCodeThread(Handle, uint32_t *);
__declspec(dllimport) int CloseHandle(Handle);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(uint32_t);
}

enum Word {
    InitialAddress = 0,
    DeepestAddress = 1,
    Depth = 2,
    Checksum = 3,
    WorkerExit = 4,
    WaitResult = 5,
    ExitCodeResult = 6,
    CloseResult = 7,
    ThreadId = 8,
    InitialCurrent = 9,
    InitialPredecessor = 17,
    DeepestCurrent = 25,
    DeepestPredecessor = 33,
    OldPredecessor = 41,
    InitialBelowPredecessor = 49,
    DeepestBelowPredecessor = 57,
    UnwoundCurrent = 65,
    UnwoundPredecessor = 73,
    UnwoundBelowPredecessor = 81,
    OverflowWorkerExit = 89,
    OverflowWait = 90,
    OverflowExitQuery = 91,
    OverflowClose = 92,
    GuaranteeCall = 93,
    GuaranteePrevious = 94,
    OverflowHits = 95,
    OverflowCode = 96,
    OverflowFaultRipOffset = 97,
    OverflowFaultPage = 98,
    OverflowReset = 99,
    OverflowRecovery = 100,
    OverflowGuardQuery = 101,
    OverflowRemove = 109,
    OverflowUnexpected = 110,
    ReportWords = 111
};

// Each query occupies eight words: requested address, return length,
// BaseAddress, AllocationBase, RegionSize, State, Protect, and Type.
// A failed query records zeroes in the six output words.
#pragma section(".gate", read, write)
__declspec(allocate(".gate")) static volatile uint64_t report[ReportWords] = {};

static constexpr uint64_t PageSize = 4096;
static constexpr uint64_t FrameCount = 200;
static constexpr uint64_t ExpectedChecksum = 81800;
static constexpr uint32_t StatusStackOverflow = 0xC00000FD;
static constexpr uint32_t ContextRip = 0xF8;
static constexpr uint32_t ContextRsp = 0x98;
static constexpr uint32_t ExecuteReadWrite = 0x40;
static constexpr uint32_t MemCommit = 0x1000;
static constexpr uint32_t MemReserve = 0x2000;

struct ExceptionRecord {
    uint32_t code;
    uint32_t flags;
    ExceptionRecord *next;
    void *address;
    uint32_t count;
    uint32_t alignment;
    uint64_t information[15];
};
struct ExceptionPointers {
    ExceptionRecord *record;
    uint8_t *context;
};


// The freestanding fixture supplies the public compiler helper called by
// clang for large fixed frames. It probes strictly page by page below the
// call site while preserving RAX and using only volatile R10/R11; RAX still carries the frame size for the caller.
__asm__(
    ".intel_syntax noprefix\n"
    ".globl __chkstk\n"
    ".def __chkstk; .scl 2; .type 32; .endef\n"
    "__chkstk:\n"
    "  mov r10, rsp\n"
    "  mov r11, rax\n"
    "1:\n"
    "  cmp r11, 4096\n"
    "  jb 2f\n"
    "  sub r10, 4096\n"
    "  test byte ptr [r10], 0\n"
    "  sub r11, 4096\n"
    "  jmp 1b\n"
    "2:\n"
    "  test r11, r11\n"
    "  je 3f\n"
    "  sub r10, 4096\n"
    "  test byte ptr [r10], 0\n"
    "3:\n"
    "  ret\n"
    ".att_syntax\n"
);

static constexpr uint64_t LargeFrameWords = 96 * 1024 / sizeof(uint64_t);

static __declspec(noinline) uint64_t large_frame(uint64_t seed) {
    volatile uint64_t frame[LargeFrameWords];
    for (uint64_t index = 0; index < LargeFrameWords; ++index)
        frame[index] = seed + index;
    return frame[0] + frame[LargeFrameWords - 1];
}

static volatile uint64_t overflow_code_base;
static volatile uint64_t overflow_fault_page;

static uint64_t context_qword(uint8_t *context, uint32_t offset) {
    uint64_t value = 0;
    for (uint32_t i = 0; i < 8; ++i)
        value |= static_cast<uint64_t>(context[offset + i]) << (8 * i);
    return value;
}

static void context_write_qword(uint8_t *context, uint32_t offset, uint64_t value) {
    for (uint32_t i = 0; i < 8; ++i)
        context[offset + i] = static_cast<uint8_t>(value >> (8 * i));
}

static __declspec(noinline) uint64_t query(Word start, uint64_t address) {
    MemoryInfo info;
    report[start] = address;
    const uint64_t length = VirtualQuery(reinterpret_cast<const void *>(address), &info, sizeof(info));
    report[start + 1] = length;
    if (length == sizeof(info)) {
        report[start + 2] = reinterpret_cast<uint64_t>(info.base);
        report[start + 3] = reinterpret_cast<uint64_t>(info.allocation_base);
        report[start + 4] = info.region_size;
        report[start + 5] = info.state;
        report[start + 6] = info.protect;
        report[start + 7] = info.type;
    } else {
        for (unsigned i = 2; i < 8; ++i)
            report[start + i] = 0;
    }
    return length;
}

// VirtualQuery may report the run beginning on the page queried. Walk down
// to the lowest contiguous writable page, then across the adjacent guard run.
// The declared 256 KiB reserve bounds both walks. No guard byte is read here.
static bool matches(Word result, Word current, uint64_t protect) {
    return report[result + 1] == sizeof(MemoryInfo) &&
           report[result + 3] == report[current + 3] &&
           report[result + 5] == 0x1000 && // MEM_COMMIT
           report[result + 6] == protect;
}

static void copy_query(Word destination, Word source) {
    for (unsigned i = 0; i < 8; ++i)
        report[destination + i] = report[source + i];
}

static __attribute__((ms_abi)) int32_t overflow_handler(ExceptionPointers *info) {
    if (info->record->code != StatusStackOverflow) {
        report[OverflowUnexpected] = info->record->code;
        return 0;
    }
    report[OverflowHits]++;
    report[OverflowCode] = info->record->code;
    const uint64_t rip = context_qword(info->context, ContextRip);
    const uint64_t rsp = context_qword(info->context, ContextRsp);
    report[OverflowFaultRipOffset] = rip - overflow_code_base;
    overflow_fault_page = rsp & ~static_cast<uint64_t>(PageSize - 1);
    report[OverflowFaultPage] = overflow_fault_page;
    // Resume in the probe's recovery epilogue. It restores the high RSP saved
    // in R11 before returning to the worker that called the probe.
    context_write_qword(info->context, ContextRip, overflow_code_base + 16);
    return -1;
}

static __declspec(noinline) bool snapshot(Word current, Word predecessor, Word reserve,
                                         uint64_t address) {
    if (query(current, address) != sizeof(MemoryInfo))
        return false;
    for (unsigned page = 0; page < 64; ++page) {
        query(predecessor, report[current + 2] - PageSize);
        if (!matches(predecessor, current, 4)) // PAGE_READWRITE
            break;
        if (report[predecessor + 2] >= report[current + 2])
            return false;
        copy_query(current, predecessor);
        if (page == 63)
            return false;
    }
    for (unsigned page = 0; page < 64; ++page) {
        // If a query failed, its result fields are zero but its requested
        // address remains available for this bounded observation.
        const uint64_t base = report[predecessor + 1] == sizeof(MemoryInfo)
                                  ? report[predecessor + 2]
                                  : report[predecessor];
        query(reserve, base - PageSize);
        if (!matches(predecessor, current, 0x104)) // PAGE_READWRITE | PAGE_GUARD
            return true;
        if (!matches(reserve, current, 0x104)) {
            // Re-query from the allocation base to see the complete reserved
            // run. Allow an inaccessible committed terminal page below it.
            const uint64_t allocation = report[current + 3];
            query(reserve, allocation);
            if (matches(reserve, current, 1)) { // PAGE_NOACCESS
                const uint64_t end = report[reserve + 2] + report[reserve + 4];
                if (end > allocation && end < report[predecessor + 2])
                    query(reserve, end);
            }
            return true;
        }
        if (report[reserve + 2] >= report[predecessor + 2])
            return false;
        copy_query(predecessor, reserve);
    }
    return false;
}

static __declspec(noinline) uint64_t descend(uint64_t depth) {
    volatile uint64_t frame[64];
    report[Depth] += 1;
    for (uint64_t i = 0; i < 64; ++i)
        frame[i] = depth + i;
    frame[63] = depth * 3 + 7;

    uint64_t inner = 0;
    if (depth == FrameCount) {
        const uint64_t address = reinterpret_cast<uint64_t>(&frame[0]);
        report[DeepestAddress] = address;
        if (snapshot(DeepestCurrent, DeepestPredecessor, DeepestBelowPredecessor, address)) {
            query(OldPredecessor, report[InitialPredecessor]);
        } else {
            report[Depth] = 0;
        }
    } else {
        inner = descend(depth + 1);
    }

    // Read after the recursive call so every frame remains live at the bottom.
    return inner + frame[0] + frame[63];
}

static uint32_t worker(void *) {
    volatile uint64_t marker = 0;
    const uint64_t address = reinterpret_cast<uint64_t>(&marker);
    report[InitialAddress] = address;
    if (!snapshot(InitialCurrent, InitialPredecessor, InitialBelowPredecessor, address))
        return 11;
    if (large_frame(3) != 3 + (3 + LargeFrameWords - 1))
        return 15;
    const uint64_t checksum = descend(1);
    report[Checksum] = checksum;
    if (!snapshot(UnwoundCurrent, UnwoundPredecessor, UnwoundBelowPredecessor, address))
        return 14;

    // The host asserts the guard-specific query outcomes separately, so a
    // fully committed implementation can establish the recursion/control baseline.
    if (report[DeepestCurrent + 1] != sizeof(MemoryInfo))
        return 12;
    if (checksum != ExpectedChecksum || report[Depth] != FrameCount ||
        report[InitialAddress] <= report[DeepestAddress])
        return 13;
    return 0;
}

static void emit_overflow_probe(uint8_t *code) {
    unsigned at = 0;
    auto byte = [&](uint8_t value) { code[at++] = value; };
    // mov r11,rsp; then repeatedly subtract one page from RSP and touch it.
    // The overflow epilogue at byte 16 restores the original RSP and returns.
    byte(0x49); byte(0x89); byte(0xE3);
    byte(0x48); byte(0x81); byte(0xEC); byte(0x00); byte(0x10); byte(0x00); byte(0x00);
    byte(0xC6); byte(0x04); byte(0x24); byte(0x5A);
    byte(0xEB); byte(0xF3);
    byte(0x4C); byte(0x89); byte(0xDC);
    byte(0xC3);
    if (at != 20)
        ExitProcess(31);
}

static uint32_t overflow_worker(void *) {
    uint32_t guarantee = 8192;
    report[GuaranteeCall] = static_cast<uint32_t>(SetThreadStackGuarantee(&guarantee));
    report[GuaranteePrevious] = guarantee;
    uint8_t *code = static_cast<uint8_t *>(VirtualAlloc(nullptr, PageSize, MemCommit | MemReserve, ExecuteReadWrite));
    if (!code)
        return 32;
    overflow_code_base = reinterpret_cast<uint64_t>(code);
    emit_overflow_probe(code);
    reinterpret_cast<void (*)()>(code)();
    report[OverflowRecovery] = 1;
    // Only the high, recovered stack may be converted back to a guard page.
    report[OverflowReset] = static_cast<uint32_t>(_resetstkoflw());
    query(OverflowGuardQuery, overflow_fault_page);
    if (report[OverflowHits] != 1 || report[OverflowReset] == 0)
        return 33;
    return 0;
}

extern "C" void entry() {
    uint32_t thread_id = 0;
    Handle thread = CreateThread(nullptr, PageSize, worker, nullptr, 0, &thread_id);
    report[ThreadId] = thread_id;
    if (!thread || !thread_id)
        ExitProcess(21);

    const uint32_t waited = WaitForSingleObject(thread, UINT32_MAX);
    report[WaitResult] = waited;
    uint32_t exit_code = UINT32_MAX;
    const int got_exit = GetExitCodeThread(thread, &exit_code);
    report[ExitCodeResult] = static_cast<uint32_t>(got_exit);
    report[WorkerExit] = exit_code;
    const int closed = CloseHandle(thread);
    report[CloseResult] = static_cast<uint32_t>(closed);
    if (!(waited == 0 && got_exit && exit_code == 0 && closed))
        ExitProcess(22);

    void *vectored = AddVectoredExceptionHandler(1, reinterpret_cast<void *>(&overflow_handler));
    if (!vectored)
        ExitProcess(23);
    uint32_t overflow_thread_id = 0;
    Handle overflow_thread = CreateThread(nullptr, PageSize, overflow_worker, nullptr, 0, &overflow_thread_id);
    if (!overflow_thread || !overflow_thread_id)
        ExitProcess(24);
    const uint32_t overflow_waited = WaitForSingleObject(overflow_thread, UINT32_MAX);
    report[OverflowWait] = overflow_waited;
    uint32_t overflow_exit = UINT32_MAX;
    const int overflow_got_exit = GetExitCodeThread(overflow_thread, &overflow_exit);
    report[OverflowExitQuery] = static_cast<uint32_t>(overflow_got_exit);
    report[OverflowWorkerExit] = overflow_exit;
    report[OverflowClose] = static_cast<uint32_t>(CloseHandle(overflow_thread));
    report[OverflowRemove] = RemoveVectoredExceptionHandler(vectored);
    ExitProcess(overflow_waited == 0 && overflow_got_exit && overflow_exit == 0 &&
                        report[OverflowClose] != 0 && report[OverflowRemove] != 0
                    ? 0
                    : 25);
}
