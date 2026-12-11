// SPDX-License-Identifier: GPL-3.0-or-later
// Negative witness: a vectored handler cannot resume at an unfetchable RIP.

typedef unsigned char U8;
typedef unsigned int U32;
typedef int I32;
typedef unsigned long long U64;
typedef void *PVOID;

#define CTX_RIP 0xf8
#define EXCEPTION_CONTINUE_EXECUTION (-1)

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

__attribute__((dllimport)) PVOID __attribute__((ms_abi)) RtlAddVectoredExceptionHandler(U32, VECTORED_HANDLER);
__attribute__((dllimport)) void __attribute__((ms_abi)) ExitProcess(U32);

static void write_rip(U8 *context, U64 value) {
    for (U32 i = 0; i < 8; i++) context[CTX_RIP + i] = (U8)(value >> (8 * i));
}

static I32 __attribute__((ms_abi)) invalid(EXCEPTION_POINTERS *info) {
    write_rip(info->context, 1);
    return EXCEPTION_CONTINUE_EXECUTION;
}

void entry(void) {
    if (!RtlAddVectoredExceptionHandler(1, invalid)) ExitProcess(2);
    __asm__ volatile("int3");
    ExitProcess(3);
}
