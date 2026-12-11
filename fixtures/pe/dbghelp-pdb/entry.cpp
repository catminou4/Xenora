// SPDX-License-Identifier: GPL-3.0-or-later

// PDB-backed dbghelp witness: the guest plants databases into the synthetic
// drives, resolves internal symbols by name and address, reads source lines
// and enumerates symbols, then exits with a per-check failure bitset added
// to the success marker 0x42.

extern "C" {

#ifndef offsetof
#define offsetof(t, m) __builtin_offsetof(t, m)
#endif

__declspec(dllimport) void* __stdcall GetCurrentProcess();
__declspec(dllimport) void* __stdcall GetModuleHandleA(const char*);
__declspec(dllimport) void* __stdcall GetCurrentThread();
__declspec(dllimport) void __stdcall RtlCaptureContext(void*);
__declspec(dllimport) void* __stdcall CreateFileA(const char*, unsigned long, unsigned long, void*, unsigned long, unsigned long, void*);
__declspec(dllimport) int __stdcall CreateDirectoryA(const char*, void*);
__declspec(dllimport) int __stdcall WriteFile(void*, const void*, unsigned long, unsigned long*, void*);
__declspec(dllimport) int __stdcall CloseHandle(void*);
__declspec(dllimport) void __stdcall ExitProcess(unsigned int) __attribute__((noreturn));

__declspec(dllimport) int __stdcall SymInitialize(void*, const char*, int);
__declspec(dllimport) int __stdcall SymSetSearchPathW(void*, const void*);
__declspec(dllimport) int __stdcall SymGetSearchPathW(void*, void*, unsigned long);
__declspec(dllimport) int __stdcall SymFromName(void*, const char*, void*);
__declspec(dllimport) int __stdcall SymFromAddr(void*, unsigned long long, unsigned long long*, void*);
__declspec(dllimport) int __stdcall SymGetLineFromAddr64(void*, unsigned long long, unsigned long*, void*);
__declspec(dllimport) int __stdcall SymGetModuleInfo64(void*, unsigned long long, void*);
__declspec(dllimport) void* __stdcall ImageNtHeader(void*);
__declspec(dllimport) void* __stdcall ImageRvaToVa(void*, void*, unsigned long long, void*);
__declspec(dllimport) int __stdcall SymEnumSymbols(void*, unsigned long long, const char*, void*, void*);
__declspec(dllimport) int __stdcall StackWalk64(unsigned long, void*, void*, void*, void*, unsigned long long, unsigned long long, unsigned long long, unsigned long long);
__declspec(dllimport) unsigned long long __stdcall SymLoadModuleExW(void*, void*, const void*, const void*, unsigned long long, unsigned long, void*, unsigned long);
__declspec(dllimport) int __stdcall SymCleanup(void*);
}

// Freestanding zeroing the compiler's struct initialization lowers to.
extern "C" void* memset(void* target, int value, unsigned long long count) {
    unsigned char* out = (unsigned char*)target;
    for (unsigned long long index = 0; index < count; index++) {
        out[index] = (unsigned char)value;
    }
    return target;
}

// The database blobs, patched post-link: ten sentinel bytes, two padding
// bytes, the patched size at offset 12 and the payload from offset 16.
#define PDB_BLOB_CAPACITY 8192
__attribute__((used))
unsigned char witness_pdb_blob[PDB_BLOB_CAPACITY] = {'X', 'E', 'N', 'P', 'D', 'B', 'L', 'O', 'B', '1'};
__attribute__((used))
unsigned char mismatched_pdb_blob[PDB_BLOB_CAPACITY] = {'X', 'E', 'N', 'P', 'D', 'B', 'L', 'O', 'B', '2'};

static unsigned long blob_size(unsigned char* blob) {
    return *(unsigned int*)(blob + 12);
}

// The debug-directory staging area the post-link patcher rewrites into a
// live IMAGE_DEBUG_DIRECTORY plus RSDS payload. The sentinel marks it.
__declspec(allocate(".rdata"))
__attribute__((used))
static const unsigned char debug_area[128] = {
    'X', 'E', 'N', 'D', 'B', 'G', '0', '1',
    // 28 bytes of IMAGE_DEBUG_DIRECTORY at offset 8, patched post-link.
    // RSDS payload at offset 8 + 28 = 36.
    [36] = 'R', 'S', 'D', 'S',
    // guid bytes of the fixture identity, in memory order.
    [40] = 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77,
    0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
    // age 7, then the pdb file name.
    [56] = 7, 0, 0, 0,
    [60] = 'w', 'i', 't', 'n', 'e', 's', 's', '.', 'p', 'd', 'b', 0,
};

// SYMBOL_INFO in the documented layout; the service writes the fields the
// offsets fix: base at 32, flags at 40, address at 56, the name at 84.
struct SymbolInfo {
    unsigned long size_of_struct;
    unsigned long type_index;
    unsigned long long reserved[2];
    unsigned long index;
    unsigned long size;
    unsigned long long mod_base;
    unsigned long flags;
    unsigned long long value;
    unsigned long long address;
    unsigned long register_;
    unsigned long scope;
    unsigned long tag;
    unsigned long name_len;
    unsigned long max_name_len;
    char name[256];
};
static_assert(offsetof(SymbolInfo, name) == 84, "documented SYMBOL_INFO layout");
static_assert(offsetof(SymbolInfo, mod_base) == 32, "documented SYMBOL_INFO layout");
static_assert(offsetof(SymbolInfo, address) == 56, "documented SYMBOL_INFO layout");

// IMAGEHLP_LINE64 in the documented layout; the file name bytes the service
// writes land directly after the forty structure bytes.
struct LineInfo {
    unsigned long size_of_struct;
    unsigned long long key;
    unsigned long line_number;
    unsigned long pad;
    char* file_name;
    unsigned long long address;
    char file_bytes[260];
};
static_assert(offsetof(LineInfo, file_name) == 24, "documented IMAGEHLP_LINE64 layout");

static unsigned long plant(const char* path, const unsigned char* bytes, unsigned long size) {
    void* file = CreateFileA(path, 0x40000000, 0, nullptr, 2, 0x80, nullptr);
    if (file == (void*)-1 || file == nullptr) {
        return 0;
    }
    unsigned long written = 0;
    int ok = WriteFile(file, bytes, size, &written, nullptr);
    CloseHandle(file);
    return ok && written == size;
}

// Raw AMD64 context and STACKFRAME64 byte areas in the exact layout the
// proven diagnostics fixture uses: rip at 0xf8, rsp at 0x98 in the context;
// the frame copies them at the offsets below.
static unsigned char walk_context[0x4d0];
static unsigned char walk_frame[264];

static void write64(unsigned char* at, unsigned long long value) {
    for (int i = 0; i < 8; i++) at[i] = (unsigned char)(value >> (i * 8));
}
static unsigned long long read64(const unsigned char* at) {
    unsigned long long value = 0;
    for (int i = 0; i < 8; i++) value |= (unsigned long long)at[i] << (i * 8);
    return value;
}
static void write32(unsigned char* at, unsigned long value) {
    for (int i = 0; i < 4; i++) at[i] = (unsigned char)(value >> (i * 8));
}

extern "C" void entry();

// Captures its own context and walks the stack: hidden_helper and its
// callers appear as frames, each resolved by symbol and source line.
// Returns a bitset: bit0 a frame resolved inside hidden_helper by line,
// bit1 at least two frames resolved a symbol, bit2 the walk ran at all.
static unsigned long capture_walk_result;
__declspec(noinline) static void capture_walk() {
    void* process = GetCurrentProcess();
    void* thread = GetCurrentThread();
    for (int i = 0; i < (int)sizeof(walk_context); i++) walk_context[i] = 0;
    write32(walk_context + 0x30, 0x100000 | 0x1 | 0x2 | 0x4);  // CONTEXT_AMD64 | control|integer|segments
    RtlCaptureContext(walk_context);
    for (int i = 0; i < (int)sizeof(walk_frame); i++) walk_frame[i] = 0;
    unsigned long long rip = read64(walk_context + 0xf8);
    unsigned long long rsp = read64(walk_context + 0x98);
    write64(walk_frame, rip);
    write64(walk_frame + 32, rsp);
    write64(walk_frame + 48, rsp);
    write32(walk_frame + 12, 3);
    write32(walk_frame + 28, 3);
    write32(walk_frame + 44, 3);
    write32(walk_frame + 60, 3);

    int symbols_resolved = 0;
    int hidden_line_hit = 0;
    int frames = 0;
    for (int step = 0; step < 8; step++) {
        if (!StackWalk64(0x8664, process, thread, walk_frame, walk_context, 0, 0, 0, 0)) {
            break;
        }
        unsigned long long pc = read64(walk_frame);
        if (pc == 0) {
            break;
        }
        frames++;
        unsigned long long displacement = 0;
        SymbolInfo frame_symbol = {};
        frame_symbol.size_of_struct = 88;
        frame_symbol.max_name_len = sizeof(frame_symbol.name);
        if (SymFromAddr(process, pc, &displacement, &frame_symbol)) {
            symbols_resolved++;
        }
        unsigned long line_disp = 0;
        LineInfo frame_line = {};
        frame_line.size_of_struct = 40;
        if (SymGetLineFromAddr64(process, pc, &line_disp, &frame_line)
            && frame_line.line_number >= 40 && frame_line.line_number <= 44) {
            hidden_line_hit = 1;
        }
    }
    capture_walk_result = (frames > 0 ? 4u : 0u)
        | (symbols_resolved >= 2 ? 2u : 0u)
        | (hidden_line_hit ? 1u : 0u);
}

// The internal function the database resolves: never exported, referenced
// only through the debug information. The magic argument performs the stack
// walk so this frame resolves through the database itself.
__declspec(noinline) static int hidden_helper(int x) {
    if (x == 4242) {
        capture_walk();
        return 0;
    }
    return x * 3 + 7;
}

__declspec(noinline) int exported_entry(int x) {
    return hidden_helper(x) + 1;
}

static unsigned long failures = 0;
static void check(int bit, int condition) {
    if (!condition) {
        failures |= 1u << bit;
    }
}

static int __stdcall enum_callback(SymbolInfo* info, unsigned long, void* context) {
    const char* want = "hidden_helper";
    int match = 1;
    for (int i = 0; want[i] || info->name[i]; i++) {
        if (want[i] != info->name[i]) {
            match = 0;
        }
    }
    if (match) {
        *(int*)context = 1;
    }
    return 1;
}

extern "C" void entry() {
    void* process = GetCurrentProcess();

    CreateDirectoryA("C:\\wrong", nullptr);
    CreateDirectoryA("C:\\corrupt", nullptr);
    CreateDirectoryA("C:\\right", nullptr);
    check(0, plant("C:\\wrong\\witness.pdb", mismatched_pdb_blob + 16, blob_size(mismatched_pdb_blob)));
    check(1, plant("C:\\right\\witness.pdb", witness_pdb_blob + 16, blob_size(witness_pdb_blob)));
    check(2, plant("C:\\corrupt\\witness.pdb", witness_pdb_blob + 16, blob_size(witness_pdb_blob) / 2));

    check(3, SymInitialize(process, nullptr, 1));
    check(4, SymSetSearchPathW(process, L"C:\\wrong"));
    unsigned short path[260] = {};
    check(5, SymGetSearchPathW(process, path, 260));
    check(6, path[0] == 'C' && path[1] == ':');

    SymbolInfo symbol = {};
    symbol.size_of_struct = 88;
    symbol.max_name_len = sizeof(symbol.name);

    // With only the mismatched database visible the internal symbol must
    // not resolve: the guid authentication rejects the foreign database.
    check(7, !SymFromName(process, "hidden_helper", &symbol));

    // The corrupt database is rejected the same way.
    check(8, SymSetSearchPathW(process, L"C:\\corrupt"));
    check(9, !SymFromName(process, "hidden_helper", &symbol));

    // With the correct database the internal symbol resolves to the exact
    // function address.
    check(10, SymSetSearchPathW(process, L"C:\\right"));
    check(11, SymFromName(process, "hidden_helper", &symbol));
    unsigned long long expected = (unsigned long long)&hidden_helper;
    check(12, symbol.address == expected);

    // Address resolution finds the same symbol with the exact displacement.
    unsigned long long displacement = 0;
    SymbolInfo by_addr = {};
    by_addr.size_of_struct = 88;
    by_addr.max_name_len = sizeof(by_addr.name);
    check(13, SymFromAddr(process, expected + 4, &displacement, &by_addr));
    check(14, displacement == 4);
    check(15, by_addr.name[0] == 'h' && by_addr.name[1] == 'i');

    // Line resolution: inside hidden_helper the database names main.c with
    // a line in the documented synthetic range.
    unsigned long line_displacement = 999;
    LineInfo line = {};
    line.size_of_struct = 40;
    check(16, SymGetLineFromAddr64(process, expected + 4, &line_displacement, &line));
    check(17, line.line_number >= 40 && line.line_number <= 44);
    check(18, line.file_name == line.file_bytes
        && line.file_bytes[0] == 'm' && line.file_bytes[4] == '.'
        && line.file_bytes[5] == 'c');

    // The module reports the pdb symbol type.
    struct {
        unsigned long size_of_struct;
        unsigned long long base;
        unsigned long size;
        unsigned long timestamp;
        unsigned long checksum;
        unsigned long numsyms;
        unsigned long symtype;
        char rest[1680 - 36];
    } module_info = {};
    module_info.size_of_struct = 1680;
    check(19, SymGetModuleInfo64(process, expected, &module_info));
    check(20, module_info.symtype == 3);

    // Enumeration with a wildcard mask finds the internal symbol.
    int found = 0;
    check(21, SymEnumSymbols(process, 0, "hidden*", (void*)&enum_callback, &found));
    check(22, found == 1);

    // ImageNtHeader validates the main image, and ImageRvaToVa translates a
    // header rva back into the image.
    void* image = GetModuleHandleA(nullptr);
    void* nt = ImageNtHeader(image);
    check(23, nt != nullptr && nt != image);
    void* back = ImageRvaToVa(nt, image, (unsigned long long)(char*)nt - (unsigned long long)(char*)image, nullptr);
    check(24, back == nt);

    // SymLoadModuleExW validates the loaded image and answers its base.
    unsigned long long loaded = SymLoadModuleExW(process, nullptr, nullptr, nullptr,
        (unsigned long long)GetModuleHandleA(nullptr), 0, nullptr, 0);
    check(25, loaded == (unsigned long long)GetModuleHandleA(nullptr));

    // The stack walk resolves hidden_helper's own frame by symbol and line.
    capture_walk_result = 0;
    hidden_helper(4242);
    check(26, (capture_walk_result & 4) != 0);
    check(27, (capture_walk_result & 2) != 0);
    check(28, (capture_walk_result & 1) != 0);

    SymCleanup(process);
    ExitProcess(0x42 + failures);
}
