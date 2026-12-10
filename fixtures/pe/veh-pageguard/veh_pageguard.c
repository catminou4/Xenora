// SPDX-License-Identifier: GPL-3.0-or-later
// Original clean-room witness for Win32 vectored handlers and one-shot guard pages.

typedef unsigned char U8;
typedef unsigned int U32;
typedef int I32;
typedef unsigned long long U64;
typedef void *PVOID;

#define CTX_RAX 0x78
#define CTX_RIP 0xf8
#define EXCEPTION_CONTINUE_SEARCH 0
#define EXCEPTION_CONTINUE_EXECUTION (-1)
#define EXCEPTION_EXECUTE_HANDLER 1
#define STATUS_GUARD_PAGE_VIOLATION 0x80000001u
#define STATUS_INTEGER_DIVIDE_BY_ZERO 0xc0000094u
#define STATUS_ACCESS_VIOLATION 0xc0000005u
#define STATUS_ILLEGAL_INSTRUCTION 0xc000001du
#define STATUS_BREAKPOINT 0x80000003u
#define MEM_COMMIT 0x1000u
#define MEM_RESERVE 0x2000u
#define PAGE_NOACCESS 0x01u
#define PAGE_READWRITE 0x04u
#define PAGE_EXECUTE_READWRITE 0x40u
#define PAGE_GUARD 0x100u
#define ERROR_INVALID_PARAMETER 87u

typedef struct _EXCEPTION_RECORD {
    U32 code;
    U32 flags;
    struct _EXCEPTION_RECORD *next;
    PVOID address;
    U32 count;
    U32 alignment;
    U64 information[15];
} EXCEPTION_RECORD;

typedef struct _EXCEPTION_POINTERS {
    EXCEPTION_RECORD *record;
    U8 *context;
} EXCEPTION_POINTERS;

typedef I32(__attribute__((ms_abi)) *VECTORED_HANDLER)(EXCEPTION_POINTERS *);
typedef I32(__attribute__((ms_abi)) *EXECUTABLE_CODE)(void);

__attribute__((dllimport)) PVOID __attribute__((ms_abi)) AddVectoredExceptionHandler(U32, VECTORED_HANDLER);
__attribute__((dllimport)) U32 __attribute__((ms_abi)) RemoveVectoredExceptionHandler(PVOID);
__attribute__((dllimport)) PVOID __attribute__((ms_abi)) AddVectoredContinueHandler(U32, VECTORED_HANDLER);
__attribute__((dllimport)) U32 __attribute__((ms_abi)) RemoveVectoredContinueHandler(PVOID);
__attribute__((dllimport)) PVOID __attribute__((ms_abi)) VirtualAlloc(PVOID, U64, U32, U32);
__attribute__((dllimport)) I32 __attribute__((ms_abi)) VirtualProtect(PVOID, U64, U32, U32 *);
__attribute__((dllimport)) U64 __attribute__((ms_abi)) VirtualQuery(PVOID, PVOID, U64);
__attribute__((dllimport)) U32 __attribute__((ms_abi)) GetLastError(void);
__attribute__((dllimport)) void __attribute__((ms_abi)) SetLastError(U32);
__attribute__((dllimport)) void __attribute__((ms_abi)) ExitProcess(U32);

static volatile U32 zero;
static volatile U64 order;
static volatile U64 guard_hits;
static volatile U64 guard_write_seen;
static volatile U64 guard_read_seen;
static volatile U64 guard_execute_seen;
static volatile U64 observer_seen;
static volatile U64 continue_seen;
static volatile U64 continue_order;
static volatile U64 divide_seen;
static volatile U64 illegal_seen;
static volatile U64 breakpoint_seen;
static volatile U64 removed_inside;
static PVOID observer_handle;
static PVOID unused_continue_handle;

static U64 context_qword(U8 *context, U32 offset) {
    U64 value = 0;
    for (U32 i = 0; i < 8; i++) value |= (U64)context[offset + i] << (8 * i);
    return value;
}

static void context_write_qword(U8 *context, U32 offset, U64 value) {
    for (U32 i = 0; i < 8; i++) context[offset + i] = (U8)(value >> (8 * i));
}

__attribute__((noinline)) static U64 divide_fault(void) {
    U64 value;
    __asm__ volatile("xorl %%edx, %%edx; movl $1, %%eax; divl %1; movq %%rax, %0"
                     : "=&r"(value)
                     : "c"(zero)
                     : "eax", "edx");
    return value;
}

static I32 __attribute__((ms_abi)) tail_handler(EXCEPTION_POINTERS *info) {
    order = (order << 4) | 1;
    if (info->record->code == STATUS_INTEGER_DIVIDE_BY_ZERO && info->record->count == 0) {
        if (!divide_seen) __asm__ volatile("int3");
        divide_seen++;
        context_write_qword(info->context, CTX_RIP, context_qword(info->context, CTX_RIP) + 2);
        context_write_qword(info->context, CTX_RAX, 0x1234);
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    if (info->record->code == STATUS_ILLEGAL_INSTRUCTION && info->record->count == 0) {
        illegal_seen++;
        context_write_qword(info->context, CTX_RIP, context_qword(info->context, CTX_RIP) + 2);
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    if (info->record->code == STATUS_BREAKPOINT && info->record->count == 0) {
        breakpoint_seen++;
        context_write_qword(info->context, CTX_RIP, context_qword(info->context, CTX_RIP) + 1);
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    if (info->record->code == STATUS_GUARD_PAGE_VIOLATION && info->record->count == 2) {
        guard_hits++;
        if (info->record->information[0] == 1) guard_write_seen = info->record->information[1];
        if (info->record->information[0] == 0) guard_read_seen = info->record->information[1];
        if (info->record->information[0] == 8) guard_execute_seen = info->record->information[1];
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

static I32 __attribute__((ms_abi)) head_handler(EXCEPTION_POINTERS *info) {
    (void)info;
    order = (order << 4) | 2;
    if (!removed_inside && unused_continue_handle) {
        removed_inside = RemoveVectoredContinueHandler(unused_continue_handle);
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

static I32 __attribute__((ms_abi)) continue_handler(EXCEPTION_POINTERS *info) {
    (void)info;
    continue_seen++;
    continue_order = (continue_order << 4) | 1;
    return EXCEPTION_CONTINUE_SEARCH;
}

static I32 __attribute__((ms_abi)) continue_head(EXCEPTION_POINTERS *info) {
    (void)info;
    continue_order = (continue_order << 4) | 2;
    return EXCEPTION_CONTINUE_SEARCH;
}

static I32 __attribute__((ms_abi)) unused_continue(EXCEPTION_POINTERS *info) {
    (void)info;
    return EXCEPTION_CONTINUE_SEARCH;
}

static I32 __attribute__((ms_abi)) observer(EXCEPTION_POINTERS *info) {
    if (info->record->code == STATUS_ACCESS_VIOLATION && info->record->count == 2 &&
        info->record->information[0] == 1 && info->record->information[1] == 0 &&
        (U64)info->record->address == context_qword(info->context, CTX_RIP)) {
        observer_seen++;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

__attribute__((noinline)) static void null_write(void) {
    *(volatile U8 *)0 = 0x5b;
}

__attribute__((noinline)) static int seh_catches_access_violation(void) {
    __try {
        null_write();
        return 0;
    } __except(EXCEPTION_EXECUTE_HANDLER) {
        return 1;
    }
}

static U32 fail(U32 code) {
    ExitProcess(code);
    return code;
}

void entry(void) {
    zero = 0;
    if (AddVectoredExceptionHandler(0, (VECTORED_HANDLER)0) || RemoveVectoredExceptionHandler(0)) fail(26);
    PVOID capacity[65];
    U32 added = 0;
    for (U32 i = 0; i < 65; i++) {
        capacity[i] = AddVectoredExceptionHandler(0, observer);
        if (capacity[i]) added++;
    }
    if (added != 64) fail(27);
    for (U32 i = 0; i < 64; i++) {
        if (!RemoveVectoredExceptionHandler(capacity[i])) fail(28);
    }
    PVOID tail = AddVectoredExceptionHandler(0, tail_handler);
    PVOID head = AddVectoredExceptionHandler(1, head_handler);
    PVOID vch = AddVectoredContinueHandler(0, continue_handler);
    PVOID vch_head = AddVectoredContinueHandler(1, continue_head);
    unused_continue_handle = AddVectoredContinueHandler(0, unused_continue);
    if (!tail || !head || !vch || !vch_head || !unused_continue_handle) fail(2);

    if (divide_fault() != 0x1234) fail(25);
    if (divide_seen != 1 || continue_seen != 2 || order != 0x2121 || continue_order != 0x2121 || !removed_inside) fail(3);
    if (!RemoveVectoredExceptionHandler(head) || RemoveVectoredExceptionHandler(head)) fail(4);
    if (!RemoveVectoredContinueHandler(vch) || RemoveVectoredContinueHandler(vch)) fail(5);
    if (!RemoveVectoredContinueHandler(vch_head) || RemoveVectoredContinueHandler(vch_head)) fail(24);
    if (!RemoveVectoredExceptionHandler(tail)) fail(6);

    U8 *base = (U8 *)VirtualAlloc(0, 0x2000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE | PAGE_GUARD);
    if (!base) fail(7);
    PVOID h = AddVectoredExceptionHandler(0, tail_handler);
    if (!h) fail(8);
    base[0] = 0x41;
    if (guard_hits != 1 || guard_write_seen != (U64)base || base[0] != 0x41) fail(9);
    U8 query[48];
    for (U32 i = 0; i < 48; i++) query[i] = 0;
    if (VirtualQuery(base, query, 48) == 0) fail(10);
    U32 protect = (U32)query[40] | ((U32)query[41] << 8) | ((U32)query[42] << 16) | ((U32)query[43] << 24);
    if (protect & PAGE_GUARD) fail(11);
    U32 old = 0;
    if (!VirtualProtect(base, 0x1000, PAGE_READWRITE | PAGE_GUARD, &old)) fail(12);
    volatile U8 readback = base[0];
    if (readback != 0x41 || guard_hits != 2 || guard_read_seen != (U64)base) fail(13);

    U8 *code = (U8 *)VirtualAlloc(0, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
    if (!code) fail(20);
    code[0] = 0xb8;
    code[1] = 0x77;
    code[2] = 0;
    code[3] = 0;
    code[4] = 0;
    code[5] = 0xc3;
    if (!VirtualProtect(code, 0x1000, PAGE_EXECUTE_READWRITE | PAGE_GUARD, &old)) fail(21);
    if (((EXECUTABLE_CODE)code)() != 0x77) fail(22);
    if (guard_hits != 3 || guard_execute_seen != (U64)code) fail(23);
    SetLastError(0);
    if (VirtualProtect(base, 0x1000, PAGE_NOACCESS | PAGE_GUARD, &old) || GetLastError() != ERROR_INVALID_PARAMETER) fail(14);
    __asm__ volatile("int3");
    __asm__ volatile("ud2");
    if (breakpoint_seen != 2 || illegal_seen != 1) fail(19);
    if (!RemoveVectoredExceptionHandler(h)) fail(15);

    observer_handle = AddVectoredExceptionHandler(0, observer);
    if (!observer_handle) fail(16);
    if (!seh_catches_access_violation() || observer_seen != 1) fail(17);
    if (!RemoveVectoredExceptionHandler(observer_handle)) fail(18);

    ExitProcess(0);
}
