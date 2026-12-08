// SPDX-License-Identifier: GPL-3.0-or-later

// Original freestanding witness for dynamically registered x64 unwind data.
// The machine code and UNWIND_INFO bytes below are written explicitly from
// Microsoft's public x64 exception-handling documentation.

using U8 = unsigned char;
using U16 = unsigned short;
using U32 = unsigned int;
using U64 = unsigned long long;
using PVOID = void *;

#define IMPORT __declspec(dllimport)
#define MSABI __attribute__((ms_abi))

extern "C" {
IMPORT PVOID MSABI VirtualAlloc(PVOID, U64, U32, U32);
IMPORT int MSABI VirtualFree(PVOID, U64, U32);
IMPORT void MSABI RaiseException(U32, U32, U32, const U64 *);
IMPORT int MSABI RtlAddFunctionTable(PVOID, U32, U64);
IMPORT int MSABI RtlDeleteFunctionTable(U64);
IMPORT int MSABI RtlInstallFunctionTableCallback(U64, U64, U32, PVOID, PVOID, PVOID);
IMPORT U64 MSABI RtlLookupFunctionEntry(U64, U64 *);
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

constexpr U32 MEM_COMMIT = 0x1000;
constexpr U32 MEM_RESERVE = 0x2000;
constexpr U32 MEM_RELEASE = 0x8000;
constexpr U32 PAGE_EXECUTE_READWRITE = 0x40;
constexpr U32 JIT_EXCEPTION = 0xE0005E11;
constexpr U64 MAGIC_R12 = 0x1122334455667788ULL;
constexpr U64 CLOBBER_R12 = 0xDEADBEEFCAFEBABEULL;
constexpr U64 CODE_LENGTH = 0x30;
constexpr U64 CALL_SITE_OFFSET = 0x29;
constexpr U64 UNWIND_OFFSET = 0x800;
constexpr U64 TABLE_OFFSET = 0x900;

enum Word {
    Magic = 0,
    DirectLookupEntry = 1,
    DirectLookupBase = 2,
    DirectCaught = 3,
    DirectR12 = 4,
    DirectExceptionAddress = 5,
    DirectContextRip = 6,
    DeletedDirect = 7,
    InstalledCallback = 8,
    CallbackLookupEntry = 9,
    CallbackLookupBase = 10,
    CallbackCalls = 11,
    CallbackContext = 12,
    CallbackLookupPc = 13,
    CallbackUnwindPc = 14,
    CallbackCaught = 15,
    CallbackR12 = 16,
    CallbackExceptionAddress = 17,
    CallbackContextRip = 18,
    DeletedCallback = 19,
    JitBase = 20,
    JitEnd = 21,
    UnexpectedReturn = 22,
    Freed = 23,
    ReportWords = 24
};

#pragma section(".gate", read, write)
__declspec(allocate(".gate")) static volatile U64 report[ReportWords] = {};

static void fail(U32 code) {
    ExitProcess(code);
}

static void write_u32(U8 *address, U32 value) {
    for (U32 i = 0; i < 4; ++i)
        address[i] = static_cast<U8>(value >> (8 * i));
}

static void write_u64(U8 *address, U64 value) {
    for (U32 i = 0; i < 8; ++i)
        address[i] = static_cast<U8>(value >> (8 * i));
}

static U64 context_qword(U8 *context, U32 offset) {
    U64 value = 0;
    for (U32 i = 0; i < 8; ++i)
        value |= static_cast<U64>(context[offset + i]) << (8 * i);
    return value;
}

// Construct a function with this prolog and body:
//   push r12; sub rsp, 0x30
//   mov r12, CLOBBER_R12
//   RaiseException(JIT_EXCEPTION, 0, 0, 0)
//   add rsp, 0x30; pop r12; ret
// The prolog is six bytes. Its unwind codes, in reverse prolog order, are
// ALLOC_SMALL for 0x30 at end offset 6 and PUSH_NONVOL r12 at end offset 2.
static void emit_jit(U8 *code, U64 raise_exception) {
    static constexpr U8 prefix[] = {
        0x41, 0x54,             // push r12
        0x48, 0x83, 0xEC, 0x30, // sub rsp, 0x30
        0x49, 0xBC,             // mov r12, imm64
    };
    static constexpr U8 middle[] = {
        0xB9, 0, 0, 0, 0,       // mov ecx, JIT_EXCEPTION (filled below)
        0x31, 0xD2,             // xor edx, edx
        0x45, 0x31, 0xC0,       // xor r8d, r8d
        0x45, 0x31, 0xC9,       // xor r9d, r9d
        0x48, 0xB8,             // mov rax, imm64
    };
    static constexpr U8 suffix[] = {
        0xFF, 0xD0,             // call rax
        0x48, 0x83, 0xC4, 0x30, // add rsp, 0x30
        0x41, 0x5C,             // pop r12
        0xC3,                   // ret
    };
    U32 at = 0;
    for (U8 byte : prefix)
        code[at++] = byte;
    write_u64(code + at, CLOBBER_R12);
    at += 8;
    for (U8 byte : middle)
        code[at++] = byte;
    write_u32(code + 17, JIT_EXCEPTION);
    write_u64(code + at, raise_exception);
    at += 8;
    for (U8 byte : suffix)
        code[at++] = byte;
    if (at != CODE_LENGTH)
        fail(71);
}

static void emit_unwind_and_table(U8 *base) {
    U8 *unwind = base + UNWIND_OFFSET;
    unwind[0] = 1;    // version 1, no flags
    unwind[1] = 6;    // prolog length
    unwind[2] = 2;    // two unwind-code slots
    unwind[3] = 0;    // no frame register
    unwind[4] = 6;    // end of sub rsp,0x30
    unwind[5] = 0x52; // UWOP_ALLOC_SMALL, opinfo 5: 5*8+8
    unwind[6] = 2;    // end of push r12
    unwind[7] = 0xC0; // UWOP_PUSH_NONVOL, opinfo 12
    U8 *table = base + TABLE_OFFSET;
    write_u32(table, 0);
    write_u32(table + 4, CODE_LENGTH);
    write_u32(table + 8, UNWIND_OFFSET);
}

static void set_magic_r12(U64 value) {
    __asm__ volatile("movq %0, %%r12" : : "r"(value) : "r12");
}

static U64 read_r12() {
    U64 value;
    __asm__ volatile("movq %%r12, %0" : "=r"(value));
    return value;
}

static int jit_filter(U32 expected, ExceptionPointers *pointers, int direct) {
    if (pointers->record->code != expected)
        return 0;
    if (direct) {
        report[DirectExceptionAddress] = reinterpret_cast<U64>(pointers->record->address);
        report[DirectContextRip] = context_qword(pointers->context, 0xF8);
    } else {
        report[CallbackExceptionAddress] = reinterpret_cast<U64>(pointers->record->address);
        report[CallbackContextRip] = context_qword(pointers->context, 0xF8);
    }
    return 1;
}

using JitFunction = void (*)();
using RuntimeCallback = U64(MSABI *)(U64, PVOID);

static U64 MSABI runtime_callback(U64 control_pc, PVOID context) {
    const U64 call = ++report[CallbackCalls];
    report[CallbackContext] = reinterpret_cast<U64>(context);
    if (call == 1)
        report[CallbackLookupPc] = control_pc;
    if (call >= 2)
        report[CallbackUnwindPc] = control_pc;
    return reinterpret_cast<U64>(context);
}

static void call_jit(U8 *code, int direct) {
    set_magic_r12(MAGIC_R12);
    __try {
        reinterpret_cast<JitFunction>(code)();
        report[UnexpectedReturn] = 1;
    } __except (jit_filter(JIT_EXCEPTION, reinterpret_cast<ExceptionPointers *>(_exception_info()), direct)) {
        if (direct)
            report[DirectCaught] = 1;
        else
            report[CallbackCaught] = 1;
    }
    if (direct)
        report[DirectR12] = read_r12();
    else
        report[CallbackR12] = read_r12();
}

extern "C" void entry() {
    report[Magic] = MAGIC_R12;
    U8 *jit = static_cast<U8 *>(VirtualAlloc(nullptr, 0x2000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE));
    if (!jit)
        fail(70);
    report[JitBase] = reinterpret_cast<U64>(jit);
    report[JitEnd] = reinterpret_cast<U64>(jit) + CODE_LENGTH;
    const U64 raise = reinterpret_cast<U64>(reinterpret_cast<PVOID>(&RaiseException));
    emit_jit(jit, raise);
    emit_unwind_and_table(jit);
    U8 *table = jit + TABLE_OFFSET;
    const U64 pc = reinterpret_cast<U64>(jit) + CALL_SITE_OFFSET;

    if (!RtlAddFunctionTable(table, 1, reinterpret_cast<U64>(jit)))
        fail(72);
    U64 base_out = 0;
    report[DirectLookupEntry] = RtlLookupFunctionEntry(pc, &base_out);
    report[DirectLookupBase] = base_out;
    call_jit(jit, 1);
    report[DeletedDirect] = RtlDeleteFunctionTable(reinterpret_cast<U64>(table));

    const U64 identifier = reinterpret_cast<U64>(jit) | 3;
    report[InstalledCallback] = RtlInstallFunctionTableCallback(
        identifier,
        reinterpret_cast<U64>(jit),
        0x1000,
        reinterpret_cast<PVOID>(&runtime_callback),
        table,
        nullptr);
    base_out = 0;
    report[CallbackLookupEntry] = RtlLookupFunctionEntry(pc, &base_out);
    report[CallbackLookupBase] = base_out;
    call_jit(jit, 0);
    report[DeletedCallback] = RtlDeleteFunctionTable(identifier);
    report[Freed] = static_cast<U64>(VirtualFree(jit, 0, MEM_RELEASE));
    ExitProcess(0);
}
