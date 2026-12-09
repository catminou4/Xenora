// SPDX-License-Identifier: GPL-3.0-or-later

// Original freestanding witness for hardware-fault delivery through Win32
// vectored exception handling. The machine-code prologue before the faulting
// store is deliberate: it makes precise mid-block architectural state visible.

using U8 = unsigned char;
using U32 = unsigned int;
using U64 = unsigned long long;
using I32 = int;
using PVOID = void *;

#define IMPORT __declspec(dllimport)
#define MSABI __attribute__((ms_abi))

extern "C" {
IMPORT PVOID MSABI AddVectoredExceptionHandler(U32, PVOID);
IMPORT U32 MSABI RemoveVectoredExceptionHandler(PVOID);
IMPORT PVOID MSABI AddVectoredContinueHandler(U32, PVOID);
IMPORT U32 MSABI RemoveVectoredContinueHandler(PVOID);
IMPORT PVOID MSABI VirtualAlloc(PVOID, U64, U32, U32);
IMPORT I32 MSABI VirtualProtect(PVOID, U64, U32, U32 *);
IMPORT U64 MSABI VirtualQuery(PVOID, PVOID, U64);
IMPORT __declspec(noreturn) void MSABI ExitProcess(U32);
}

struct ExceptionRecord {
    U32 code;
    U32 flags;
    ExceptionRecord *next;
    PVOID address;
    U32 count;
    U32 alignment;
    U64 information[15];
};
struct ExceptionPointers {
    ExceptionRecord *record;
    U8 *context;
};
using VectoredHandler = I32(MSABI *)(ExceptionPointers *);
using Code = void (*)();

constexpr U32 MEM_COMMIT = 0x1000;
constexpr U32 MEM_RESERVE = 0x2000;
constexpr U32 PAGE_NOACCESS = 0x01;
constexpr U32 PAGE_READWRITE = 0x04;
constexpr U32 PAGE_WRITECOPY = 0x08;
constexpr U32 PAGE_EXECUTE_READWRITE = 0x40;
constexpr U32 PAGE_GUARD = 0x100;
constexpr U32 STATUS_ACCESS_VIOLATION = 0xC0000005;
constexpr U32 STATUS_INTEGER_DIVIDE_BY_ZERO = 0xC0000094;
constexpr U32 STATUS_BREAKPOINT = 0x80000003;
constexpr U32 STATUS_GUARD_PAGE_VIOLATION = 0x80000001;
constexpr U32 STATUS_SINGLE_STEP = 0x80000004;
constexpr I32 CONTINUE_SEARCH = 0;
constexpr I32 CONTINUE_EXECUTION = -1;
constexpr U32 CTX_EFLAGS = 0x44;
constexpr U32 CTX_RAX = 0x78;
constexpr U32 CTX_RBX = 0x90;
constexpr U32 CTX_RCX = 0x80;
constexpr U32 CTX_R12 = 0xD8;
constexpr U32 CTX_RIP = 0xF8;
constexpr U64 MAGIC = 0x48574641554C5453ULL; // HWFAULTS-ish tag

enum Word {
    Magic = 0,
    Order = 1,
    PreciseHits = 2,
    PreciseCode = 3,
    PreciseKind = 4,
    PreciseAddress = 5,
    PreciseExceptionRip = 6,
    PreciseContextRip = 7,
    PreciseInsnOffset = 8,
    PreciseRbx = 9,
    PreciseR12 = 10,
    PreciseRcx = 11,
    PreciseRepairOld = 12,
    PreciseWrite = 13,
    DivideHits = 14,
    DivideResult = 15,
    DivideVchCount = 16,
    DivideVchRax = 17,
    DivideVchRipDelta = 18,
    BreakpointHits = 19,
    BreakpointVchRipDelta = 20,
    BreakpointContinued = 21,
    GuardHits = 22,
    GuardKind = 23,
    GuardAddress = 24,
    GuardQueryProtect = 25,
    GuardSecondWrite = 26,
    WriteCopyHits = 27,
    WriteCopyBeforeProtect = 28,
    WriteCopyAfterProtect = 29,
    WriteCopyOtherProtect = 30,
    WriteCopyValue = 31,
    ContinueOrder = 32,
    Removed = 33,
    Unexpected = 34,
    SingleStepHits = 35,
    SingleStepFirstOffset = 36,
    SingleStepFirstEflags = 37,
    SingleStepFirstRbx = 38,
    SingleStepSecondOffset = 39,
    SingleStepSecondEflags = 40,
    SingleStepSecondR12 = 41,
    SingleStepContinued = 42,
    ReportWords = 48
};

#pragma section(".gate", read, write)
__declspec(allocate(".gate")) static volatile U64 report[ReportWords] = {};

static volatile U32 zero;
static volatile U32 stage;
static volatile U64 precise_target;
static volatile U64 precise_code_base;
static volatile U64 single_code_base;

static void fail(U32 code) {
    ExitProcess(code);
}

static U64 context_qword(U8 *context, U32 offset) {
    U64 value = 0;
    for (U32 i = 0; i < 8; ++i)
        value |= static_cast<U64>(context[offset + i]) << (8 * i);
    return value;
}

static void context_write_qword(U8 *context, U32 offset, U64 value) {
    for (U32 i = 0; i < 8; ++i)
        context[offset + i] = static_cast<U8>(value >> (8 * i));
}

static U32 context_dword(U8 *context, U32 offset) {
    U32 value = 0;
    for (U32 i = 0; i < 4; ++i)
        value |= static_cast<U32>(context[offset + i]) << (8 * i);
    return value;
}

static void context_write_dword(U8 *context, U32 offset, U32 value) {
    for (U32 i = 0; i < 4; ++i)
        context[offset + i] = static_cast<U8>(value >> (8 * i));
}

static U32 query_protect(PVOID address) {
    U8 query[48] = {};
    if (VirtualQuery(address, query, sizeof(query)) != sizeof(query))
        return 0xFFFFFFFF;
    return static_cast<U32>(query[36]) | (static_cast<U32>(query[37]) << 8) |
           (static_cast<U32>(query[38]) << 16) | (static_cast<U32>(query[39]) << 24);
}

static I32 MSABI observer(ExceptionPointers *info) {
    (void)info;
    report[Order] = (report[Order] << 4) | 1;
    return CONTINUE_SEARCH;
}

static I32 MSABI handler(ExceptionPointers *info) {
    report[Order] = (report[Order] << 4) | 2;
    const U32 code = info->record->code;
    const U64 rip = context_qword(info->context, CTX_RIP);
    if (stage == 1 && code == STATUS_ACCESS_VIOLATION && info->record->count == 2) {
        report[PreciseHits]++;
        report[PreciseCode] = code;
        report[PreciseKind] = info->record->information[0];
        report[PreciseAddress] = info->record->information[1];
        report[PreciseExceptionRip] = reinterpret_cast<U64>(info->record->address);
        report[PreciseContextRip] = rip;
        report[PreciseInsnOffset] = rip - precise_code_base;
        report[PreciseRbx] = context_qword(info->context, CTX_RBX);
        report[PreciseR12] = context_qword(info->context, CTX_R12);
        report[PreciseRcx] = context_qword(info->context, CTX_RCX);
        U32 old = 0;
        if (!VirtualProtect(reinterpret_cast<PVOID>(precise_target), 0x1000, PAGE_READWRITE, &old))
            return CONTINUE_SEARCH;
        report[PreciseRepairOld] = old;
        return CONTINUE_EXECUTION;
    }
    if (stage == 2 && code == STATUS_INTEGER_DIVIDE_BY_ZERO && info->record->count == 0) {
        report[DivideHits]++;
        context_write_qword(info->context, CTX_RAX, 0x1234);
        context_write_qword(info->context, CTX_RIP, rip + 2);
        return CONTINUE_EXECUTION;
    }
    if (stage == 3 && code == STATUS_BREAKPOINT && info->record->count == 0) {
        report[BreakpointHits]++;
        context_write_qword(info->context, CTX_RIP, rip + 1);
        return CONTINUE_EXECUTION;
    }
    if (stage == 4 && code == STATUS_GUARD_PAGE_VIOLATION && info->record->count == 2) {
        report[GuardHits]++;
        report[GuardKind] = info->record->information[0];
        report[GuardAddress] = info->record->information[1];
        return CONTINUE_EXECUTION;
    }
    if (stage == 6 && code == STATUS_SINGLE_STEP && info->record->count == 0) {
        const U32 hit = static_cast<U32>(++report[SingleStepHits]);
        const U32 eflags = context_dword(info->context, CTX_EFLAGS);
        if (hit == 1) {
            report[SingleStepFirstOffset] = rip - single_code_base;
            report[SingleStepFirstEflags] = eflags;
            report[SingleStepFirstRbx] = context_qword(info->context, CTX_RBX);
            // Continue stepping exactly once more: the processor cleared TF
            // for handler entry, so the continuation must restore it explicitly.
            context_write_dword(info->context, CTX_EFLAGS, eflags | 0x100);
        } else if (hit == 2) {
            report[SingleStepSecondOffset] = rip - single_code_base;
            report[SingleStepSecondEflags] = eflags;
            report[SingleStepSecondR12] = context_qword(info->context, CTX_R12);
        }
        return CONTINUE_EXECUTION;
    }
    report[Unexpected] = code;
    return CONTINUE_SEARCH;
}

static void observe_continue(ExceptionPointers *info);

static I32 MSABI continue_tail(ExceptionPointers *info) {
    report[ContinueOrder] = (report[ContinueOrder] << 4) | 1;
    observe_continue(info);
    return CONTINUE_SEARCH;
}

static I32 MSABI continue_head(ExceptionPointers *info) {
    report[ContinueOrder] = (report[ContinueOrder] << 4) | 2;
    observe_continue(info);
    return CONTINUE_SEARCH;
}

static void observe_continue(ExceptionPointers *info) {
    const U64 rip = context_qword(info->context, CTX_RIP);
    if (info->record->code == STATUS_INTEGER_DIVIDE_BY_ZERO) {
        report[DivideVchCount]++;
        report[DivideVchRax] = context_qword(info->context, CTX_RAX);
        report[DivideVchRipDelta] = rip - reinterpret_cast<U64>(info->record->address);
    }
    if (info->record->code == STATUS_BREAKPOINT)
        report[BreakpointVchRipDelta] = rip - reinterpret_cast<U64>(info->record->address);
}

__attribute__((noinline)) static U64 divide_fault() {
    U64 value;
    __asm__ volatile("xorl %%edx, %%edx; movl $1, %%eax; divl %1; movq %%rax, %0"
                     : "=&r"(value)
                     : "c"(zero)
                     : "eax", "edx");
    return value;
}

static void emit_precise_store(U8 *code, U64 target) {
    U32 at = 0;
    auto byte = [&](U8 value) { code[at++] = value; };
    auto imm64 = [&](U64 value) {
        for (U32 i = 0; i < 8; ++i)
            byte(static_cast<U8>(value >> (8 * i)));
    };
    byte(0x53);                                  // push rbx
    byte(0x41); byte(0x54);                      // push r12
    byte(0x48); byte(0xBB); imm64(0x1122);       // mov rbx,0x1122
    byte(0x49); byte(0xBC); imm64(0x3344);       // mov r12,0x3344
    byte(0x48); byte(0xB9); imm64(target);       // mov rcx,target
    byte(0xC6); byte(0x01); byte(0x5B);          // mov byte [rcx],0x5b
    byte(0x41); byte(0x5C);                      // pop r12
    byte(0x5B);                                  // pop rbx
    byte(0xC3);                                  // ret
    if (at != 40)
        fail(81);
}

static void emit_single_step(U8 *code) {
    U32 at = 0;
    auto byte = [&](U8 value) { code[at++] = value; };
    auto imm64 = [&](U64 value) {
        for (U32 i = 0; i < 8; ++i)
            byte(static_cast<U8>(value >> (8 * i)));
    };
    byte(0x53);                                  // push rbx
    byte(0x41); byte(0x54);                      // push r12
    byte(0x9C);                                  // pushfq
    byte(0x58);                                  // pop rax
    byte(0x48); byte(0x0D); byte(0x00); byte(0x01); byte(0x00); byte(0x00); // or rax,0x100
    byte(0x50);                                  // push rax
    byte(0x9D);                                  // popfq: arms TF after its successor
    byte(0x48); byte(0xBB); imm64(0x1122);       // mov rbx,0x1122; first trap victim
    byte(0x49); byte(0xBC); imm64(0x3344);       // mov r12,0x3344; second trap victim
    byte(0x41); byte(0x5C);                      // pop r12
    byte(0x5B);                                  // pop rbx
    byte(0xC3);                                  // ret
    if (at != 37)
        fail(87);
}

extern "C" void entry() {
    report[Magic] = MAGIC;
    zero = 0;
    PVOID observer_handle = AddVectoredExceptionHandler(1, reinterpret_cast<PVOID>(&observer));
    PVOID handler_handle = AddVectoredExceptionHandler(0, reinterpret_cast<PVOID>(&handler));
    PVOID continue_head_handle = AddVectoredContinueHandler(1, reinterpret_cast<PVOID>(&continue_head));
    PVOID continue_tail_handle = AddVectoredContinueHandler(0, reinterpret_cast<PVOID>(&continue_tail));
    if (!observer_handle || !handler_handle || !continue_head_handle || !continue_tail_handle)
        fail(80);

    U8 *target = static_cast<U8 *>(VirtualAlloc(nullptr, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE));
    U8 *code = static_cast<U8 *>(VirtualAlloc(nullptr, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE));
    if (!target || !code)
        fail(82);
    precise_target = reinterpret_cast<U64>(target);
    precise_code_base = reinterpret_cast<U64>(code);
    emit_precise_store(code, precise_target);
    U32 old = 0;
    if (!VirtualProtect(target, 0x1000, PAGE_NOACCESS, &old))
        fail(83);
    stage = 1;
    reinterpret_cast<Code>(code)();
    report[PreciseWrite] = target[0];

    stage = 2;
    report[DivideResult] = divide_fault();

    stage = 3;
    __asm__ volatile("int3");
    report[BreakpointContinued] = 1;

    stage = 4;
    U8 *guard = static_cast<U8 *>(VirtualAlloc(nullptr, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE | PAGE_GUARD));
    if (!guard)
        fail(84);
    guard[0] = 0x41;
    guard[0] = 0x42;
    report[GuardQueryProtect] = query_protect(guard);
    report[GuardSecondWrite] = guard[0];

    stage = 5;
    U8 *copy = static_cast<U8 *>(VirtualAlloc(nullptr, 0x2000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE));
    if (!copy)
        fail(85);
    copy[0] = 0x31;
    copy[0x1000] = 0x32;
    if (!VirtualProtect(copy, 0x2000, PAGE_WRITECOPY, &old))
        fail(86);
    report[WriteCopyBeforeProtect] = query_protect(copy);
    copy[0] = 0x63;
    report[WriteCopyHits] = report[PreciseHits] + report[DivideHits] + report[BreakpointHits] + report[GuardHits];
    report[WriteCopyAfterProtect] = query_protect(copy);
    report[WriteCopyOtherProtect] = query_protect(copy + 0x1000);
    report[WriteCopyValue] = copy[0];

    stage = 6;
    single_code_base = precise_code_base + 0x80;
    emit_single_step(code + 0x80);
    reinterpret_cast<Code>(code + 0x80)();
    report[SingleStepContinued] = 1;

    U32 removed = 0;
    removed += RemoveVectoredExceptionHandler(observer_handle) ? 1 : 0;
    removed += RemoveVectoredExceptionHandler(handler_handle) ? 2 : 0;
    removed += RemoveVectoredContinueHandler(continue_head_handle) ? 4 : 0;
    removed += RemoveVectoredContinueHandler(continue_tail_handle) ? 8 : 0;
    report[Removed] = removed;
    ExitProcess(0);
}
