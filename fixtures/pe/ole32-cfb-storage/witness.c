// SPDX-License-Identifier: GPL-3.0-or-later
// Original ole32 structured-storage witness. It uses no CRT and reports
// progress through the process exit code.

typedef unsigned long long u64;
typedef unsigned int u32;
typedef unsigned short u16;
typedef unsigned char u8;
typedef int i32;
typedef i32 HRESULT;
typedef u32 DWORD;
typedef u16 WORD;
typedef u64 ULONG_PTR;
typedef u64 SIZE_T;
typedef void *PVOID;
typedef void *HANDLE;
typedef u64 HGLOBAL;
typedef u64 ULARGE_INTEGER;
typedef u64 LARGE_INTEGER;
typedef u16 WCHAR;

#define TRUE 1
#define FALSE 0
#define S_OK 0
#define S_FALSE 1
#define STGM_READ 0u
#define STGM_READWRITE 2u
#define STGM_CREATE 0x1000u
#define STGM_TRANSACTED 0x10000u
#define STATFLAG_DEFAULT 0u
#define STREAM_SEEK_SET 0u
#define GENERIC_READ 0x80000000u
#define GENERIC_WRITE 0x40000000u
#define CREATE_ALWAYS 2u
#define OPEN_EXISTING 3u
#define FILE_ATTRIBUTE_NORMAL 0x80u
#define STG_E_INVALIDHEADER ((HRESULT)0x800300fb)
#define STG_E_REVERTED ((HRESULT)0x80030102)
#define STG_E_FILEALREADYEXISTS ((HRESULT)0x80030050)
#define STG_E_FILENOTFOUND ((HRESULT)0x80030002)
#define STG_E_ACCESSDENIED ((HRESULT)0x80030005)
#define STG_E_INVALIDNAME ((HRESULT)0x800300fc)

typedef struct GUID { u32 a; u16 b; u16 c; u8 d[8]; } GUID;
typedef struct STGOPTIONS { u16 usVersion; u16 reserved; u32 ulSectorSize; const WCHAR *pwcsTemplateFile; } STGOPTIONS;
typedef struct STATSTG {
    WCHAR *pwcsName;
    u32 type;
    u32 pad0;
    ULARGE_INTEGER cbSize;
    GUID clsid;
    u32 grfStateBits;
    u32 pad1;
    u64 ctime;
    u64 mtime;
    u64 atime;
    u32 grfMode;
    u32 grfLocksSupported;
    u32 pad2;
} STATSTG;

typedef struct IUnknown IUnknown;
typedef struct IStream IStream;
typedef struct IStorage IStorage;
typedef struct IEnumSTATSTG IEnumSTATSTG;
typedef struct ILockBytes ILockBytes;
typedef struct IUnknownVtbl {
    HRESULT (__stdcall *QueryInterface)(IUnknown *, const GUID *, void **);
    u32 (__stdcall *AddRef)(IUnknown *);
    u32 (__stdcall *Release)(IUnknown *);
} IUnknownVtbl;
struct IUnknown { const IUnknownVtbl *lpVtbl; };

typedef struct IStreamVtbl {
    HRESULT (__stdcall *QueryInterface)(IStream *, const GUID *, void **);
    u32 (__stdcall *AddRef)(IStream *);
    u32 (__stdcall *Release)(IStream *);
    HRESULT (__stdcall *Read)(IStream *, void *, u32, u32 *);
    HRESULT (__stdcall *Write)(IStream *, const void *, u32, u32 *);
    HRESULT (__stdcall *Seek)(IStream *, LARGE_INTEGER, u32, ULARGE_INTEGER *);
    HRESULT (__stdcall *SetSize)(IStream *, ULARGE_INTEGER);
    HRESULT (__stdcall *CopyTo)(IStream *, IStream *, ULARGE_INTEGER, ULARGE_INTEGER *, ULARGE_INTEGER *);
    HRESULT (__stdcall *Commit)(IStream *, u32);
    HRESULT (__stdcall *Revert)(IStream *);
    HRESULT (__stdcall *LockRegion)(IStream *, ULARGE_INTEGER, ULARGE_INTEGER, u32);
    HRESULT (__stdcall *UnlockRegion)(IStream *, ULARGE_INTEGER, ULARGE_INTEGER, u32);
    HRESULT (__stdcall *Stat)(IStream *, STATSTG *, u32);
    HRESULT (__stdcall *Clone)(IStream *, IStream **);
} IStreamVtbl;
struct IStream { const IStreamVtbl *lpVtbl; };

typedef struct IStorageVtbl {
    HRESULT (__stdcall *QueryInterface)(IStorage *, const GUID *, void **);
    u32 (__stdcall *AddRef)(IStorage *);
    u32 (__stdcall *Release)(IStorage *);
    HRESULT (__stdcall *CreateStream)(IStorage *, const WCHAR *, u32, u32, u32, IStream **);
    HRESULT (__stdcall *OpenStream)(IStorage *, const WCHAR *, void *, u32, u32, IStream **);
    HRESULT (__stdcall *CreateStorage)(IStorage *, const WCHAR *, u32, u32, u32, IStorage **);
    HRESULT (__stdcall *OpenStorage)(IStorage *, const WCHAR *, IStorage *, u32, u16 **, u32, IStorage **);
    HRESULT (__stdcall *CopyTo)(IStorage *, u32, const GUID *, void *, IStorage *);
    HRESULT (__stdcall *MoveElementTo)(IStorage *, const WCHAR *, IStorage *, const WCHAR *, u32);
    HRESULT (__stdcall *Commit)(IStorage *, u32);
    HRESULT (__stdcall *Revert)(IStorage *);
    HRESULT (__stdcall *EnumElements)(IStorage *, u32, void *, u32, IEnumSTATSTG **);
    HRESULT (__stdcall *DestroyElement)(IStorage *, const WCHAR *);
    HRESULT (__stdcall *RenameElement)(IStorage *, const WCHAR *, const WCHAR *);
    HRESULT (__stdcall *SetElementTimes)(IStorage *, const WCHAR *, const u64 *, const u64 *, const u64 *);
    HRESULT (__stdcall *SetClass)(IStorage *, const GUID *);
    HRESULT (__stdcall *SetStateBits)(IStorage *, u32, u32);
    HRESULT (__stdcall *Stat)(IStorage *, STATSTG *, u32);
} IStorageVtbl;
struct IStorage { const IStorageVtbl *lpVtbl; };

typedef struct IEnumSTATSTGVtbl {
    HRESULT (__stdcall *QueryInterface)(IEnumSTATSTG *, const GUID *, void **);
    u32 (__stdcall *AddRef)(IEnumSTATSTG *);
    u32 (__stdcall *Release)(IEnumSTATSTG *);
    HRESULT (__stdcall *Next)(IEnumSTATSTG *, u32, STATSTG *, u32 *);
    HRESULT (__stdcall *Skip)(IEnumSTATSTG *, u32);
    HRESULT (__stdcall *Reset)(IEnumSTATSTG *);
    HRESULT (__stdcall *Clone)(IEnumSTATSTG *, IEnumSTATSTG **);
} IEnumSTATSTGVtbl;
struct IEnumSTATSTG { const IEnumSTATSTGVtbl *lpVtbl; };

typedef struct ILockBytesVtbl {
    HRESULT (__stdcall *QueryInterface)(ILockBytes *, const GUID *, void **);
    u32 (__stdcall *AddRef)(ILockBytes *);
    u32 (__stdcall *Release)(ILockBytes *);
    HRESULT (__stdcall *ReadAt)(ILockBytes *, ULARGE_INTEGER, void *, u32, u32 *);
    HRESULT (__stdcall *WriteAt)(ILockBytes *, ULARGE_INTEGER, const void *, u32, u32 *);
    HRESULT (__stdcall *Flush)(ILockBytes *);
    HRESULT (__stdcall *SetSize)(ILockBytes *, ULARGE_INTEGER);
    HRESULT (__stdcall *LockRegion)(ILockBytes *, ULARGE_INTEGER, ULARGE_INTEGER, u32);
    HRESULT (__stdcall *UnlockRegion)(ILockBytes *, ULARGE_INTEGER, ULARGE_INTEGER, u32);
    HRESULT (__stdcall *Stat)(ILockBytes *, STATSTG *, u32);
} ILockBytesVtbl;
struct ILockBytes { const ILockBytesVtbl *lpVtbl; };

__declspec(dllimport) HRESULT __stdcall StgCreateDocfile(const WCHAR *, u32, u32, IStorage **);
__declspec(dllimport) HRESULT __stdcall StgOpenStorage(const WCHAR *, IStorage *, u32, u16 **, u32, IStorage **);
__declspec(dllimport) HRESULT __stdcall StgCreateStorageEx(const WCHAR *, u32, u32, u32, STGOPTIONS *, void *, const GUID *, IStorage **);
__declspec(dllimport) HRESULT __stdcall StgOpenStorageEx(const WCHAR *, u32, u32, u32, STGOPTIONS *, void *, const GUID *, IStorage **);
__declspec(dllimport) HRESULT __stdcall StgIsStorageFile(const WCHAR *);
__declspec(dllimport) HRESULT __stdcall CreateILockBytesOnHGlobal(HGLOBAL, i32, ILockBytes **);
__declspec(dllimport) HRESULT __stdcall GetHGlobalFromILockBytes(ILockBytes *, HGLOBAL *);
__declspec(dllimport) HRESULT __stdcall StgCreateDocfileOnILockBytes(ILockBytes *, u32, u32, IStorage **);
__declspec(dllimport) HRESULT __stdcall StgOpenStorageOnILockBytes(ILockBytes *, IStorage *, u32, u16 **, u32, IStorage **);
__declspec(dllimport) HRESULT __stdcall StgIsStorageILockBytes(ILockBytes *);
__declspec(dllimport) HRESULT __stdcall WriteClassStg(IStorage *, const GUID *);
__declspec(dllimport) HRESULT __stdcall ReadClassStg(IStorage *, GUID *);
__declspec(dllimport) HRESULT __stdcall WriteFmtUserTypeStg(IStorage *, u32, const WCHAR *);
__declspec(dllimport) HRESULT __stdcall ReadFmtUserTypeStg(IStorage *, u32 *, WCHAR **);
__declspec(dllimport) void *__stdcall CoTaskMemAlloc(SIZE_T);
__declspec(dllimport) void __stdcall CoTaskMemFree(void *);
__declspec(dllimport) HGLOBAL __stdcall GlobalAlloc(u32, SIZE_T);
__declspec(dllimport) HGLOBAL __stdcall GlobalFree(HGLOBAL);
__declspec(dllimport) HANDLE __stdcall CreateFileA(const char *, DWORD, DWORD, PVOID, DWORD, DWORD, HANDLE);
__declspec(dllimport) i32 __stdcall WriteFile(HANDLE, const void *, DWORD, DWORD *, PVOID);
__declspec(dllimport) i32 __stdcall CloseHandle(HANDLE);
__declspec(dllimport) void __stdcall ExitProcess(u32);

static unsigned char payload[5000];
static unsigned char output[5000];

static void exit_code(unsigned int code) {
    ExitProcess(code);
    for (;;) {}
}

static int same(const unsigned char *a, const unsigned char *b, unsigned int n) {
    for (unsigned int i = 0; i < n; i++) if (a[i] != b[i]) return 0;
    return 1;
}

static void wide(WCHAR *out, const char *in) {
    while (*in) {
        *out++ = (unsigned char)*in++;
    }
    *out = 0;
}

static int wide_equal(const WCHAR *a, const WCHAR *b) {
    while (*a && *a == *b) {
        a++;
        b++;
    }
    return *a == *b;
}

static unsigned int file_storage_test(void) {
    WCHAR path[64];
    WCHAR name[64];
    WCHAR renamed[64];
    IStorage *root = 0;
    IStorage *again = 0;
    IStream *stream = 0;
    IStream *clone = 0;
    IEnumSTATSTG *enumerator = 0;
    STATSTG stat;
    u32 count = 0;
    ULARGE_INTEGER at = 0;
    GUID clsid = {0x12345678, 0xabcd, 0xdef0, {1,2,3,4,5,6,7,8}};
    GUID readback;

    wide(path, "C:\\olecf-test.cfb");
    if (StgCreateDocfile(path, STGM_CREATE | STGM_READWRITE, 0, &root) != S_OK || !root) return 10;
    wide(name, "payload");
    if (root->lpVtbl->CreateStream(root, name, STGM_READWRITE, 0, 0, &stream) != S_OK || !stream) return 11;
    if (stream->lpVtbl->Write(stream, payload, sizeof(payload), &count) != S_OK || count != sizeof(payload)) return 12;
    if (stream->lpVtbl->Seek(stream, 0, STREAM_SEEK_SET, &at) != S_OK || at != 0) return 13;
    if (stream->lpVtbl->Clone(stream, &clone) != S_OK || !clone) return 14;
    if (clone->lpVtbl->Seek(clone, 17, STREAM_SEEK_SET, &at) != S_OK || at != 17) return 15;
    if (stream->lpVtbl->Seek(stream, 0, STREAM_SEEK_SET, &at) != S_OK) return 16;
    if (stream->lpVtbl->Read(stream, output, sizeof(payload), &count) != S_OK || count != sizeof(payload)) return 17;
    if (!same(output, payload, sizeof(payload))) return 18;
    if (stream->lpVtbl->Stat(stream, &stat, STATFLAG_DEFAULT) != S_OK || stat.cbSize != sizeof(payload)) return 19;
    if (stat.pwcsName) CoTaskMemFree(stat.pwcsName);
    clone->lpVtbl->Release(clone);
    stream->lpVtbl->Release(stream);

    if (WriteClassStg(root, &clsid) != S_OK) return 20;
    if (ReadClassStg(root, &readback) != S_OK || readback.a != clsid.a || readback.b != clsid.b) return 21;
    wide(renamed, "renamed");
    if (root->lpVtbl->RenameElement(root, name, renamed) != S_OK) return 22;
    if (root->lpVtbl->EnumElements(root, 0, 0, 0, &enumerator) != S_OK || !enumerator) return 23;
    count = 0;
    if (enumerator->lpVtbl->Next(enumerator, 4, &stat, &count) != S_FALSE || count != 1) return 24;
    if (stat.pwcsName) CoTaskMemFree(stat.pwcsName);
    enumerator->lpVtbl->Release(enumerator);
    if (root->lpVtbl->DestroyElement(root, renamed) != S_OK) return 25;
    root->lpVtbl->Release(root);

    if (StgIsStorageFile(path) != S_OK) return 26;
    if (StgOpenStorage(path, 0, STGM_READWRITE, 0, 0, &again) != S_OK || !again) return 27;
    again->lpVtbl->Release(again);
    if (StgOpenStorage(path, 0, STGM_READWRITE, 0, 0, &again) != S_OK) return 28;
    again->lpVtbl->Release(again);
    return 0;
}

static unsigned int transaction_test(void) {
    WCHAR path[64];
    WCHAR name[32];
    IStorage *root = 0;
    IStream *stream = 0;
    u32 count = 0;
    wide(path, "C:\\olecf-tx.cfb");
    wide(name, "doomed");
    if (StgCreateDocfile(path, STGM_CREATE | STGM_READWRITE | STGM_TRANSACTED, 0, &root) != S_OK) return 40;
    if (root->lpVtbl->CreateStream(root, name, STGM_READWRITE, 0, 0, &stream) != S_OK) return 41;
    if (root->lpVtbl->Revert(root) != S_OK) return 42;
    if (stream->lpVtbl->Write(stream, payload, 1, 0) != STG_E_REVERTED) return 43;
    stream->lpVtbl->Release(stream);
    root->lpVtbl->Release(root);

    wide(path, "C:\\olecf-tx-commit.cfb");
    if (StgCreateDocfile(path, STGM_CREATE | STGM_READWRITE | STGM_TRANSACTED, 0, &root) != S_OK) return 44;
    if (root->lpVtbl->CreateStream(root, name, STGM_READWRITE, 0, 0, &stream) != S_OK) return 45;
    if (stream->lpVtbl->Write(stream, payload, 8, &count) != S_OK || count != 8) return 46;
    if (stream->lpVtbl->Commit(stream, 0) != S_OK) return 47;
    if (root->lpVtbl->Commit(root, 0) != S_OK) return 48;
    stream->lpVtbl->Release(stream);
    root->lpVtbl->Release(root);
    if (StgOpenStorage(path, 0, STGM_READ, 0, 0, &root) != S_OK) return 49;
    if (root->lpVtbl->OpenStream(root, name, 0, STGM_READ, 0, &stream) != S_OK) return 50;
    stream->lpVtbl->Release(stream);
    root->lpVtbl->Release(root);
    return 0;
}

static unsigned int memory_test(void) {
    ILockBytes *lock = 0;
    IStorage *root = 0;
    HGLOBAL global;
    HGLOBAL returned = 0;
    unsigned char signature[8];
    u32 count = 0;
    global = GlobalAlloc(0, 8192);
    if (!global) return 50;
    if (CreateILockBytesOnHGlobal(global, 1, &lock) != S_OK || !lock) return 51;
    if (GetHGlobalFromILockBytes(lock, &returned) != S_OK || returned != global) return 52;
    if (StgCreateDocfileOnILockBytes(lock, STGM_CREATE | STGM_READWRITE, 0, &root) != S_OK) return 53;
    root->lpVtbl->Release(root);
    if (StgIsStorageILockBytes(lock) != S_OK) return 54;
    if (lock->lpVtbl->ReadAt(lock, 0, signature, 8, &count) != S_OK || count != 8) return 55;
    if (signature[0] != 0xd0 || signature[1] != 0xcf || signature[2] != 0x11 || signature[3] != 0xe0) return 56;
    if (StgOpenStorageOnILockBytes(lock, 0, STGM_READ, 0, 0, &root) != S_OK || !root) return 57;
    root->lpVtbl->Release(root);
    lock->lpVtbl->Release(lock);
    /* fDeleteOnRelease transferred ownership of global to the lock object. */
    return 0;
}

static unsigned int tree_threshold_test(void) {
    WCHAR path[64];
    WCHAR name[64];
    IStorage *root = 0;
    IStream *stream = 0;
    STATSTG stat;
    u32 count = 0;
    wide(path, "C:\\olecf-tree.cfb");
    if (StgCreateDocfile(path, STGM_CREATE | STGM_READWRITE, 0, &root) != S_OK) return 70;
    for (unsigned int i = 0; i < 36; i++) {
        name[0] = (WCHAR)'s';
        name[1] = (WCHAR)('0' + i / 10);
        name[2] = (WCHAR)('0' + i % 10);
        name[3] = 0;
        if (root->lpVtbl->CreateStream(root, name, STGM_READWRITE, 0, 0, &stream) != S_OK) return 71;
        if (stream->lpVtbl->Write(stream, payload + i, 1, &count) != S_OK || count != 1) return 72;
        stream->lpVtbl->Release(stream);
    }
    wide(name, "threshold");
    if (root->lpVtbl->CreateStream(root, name, STGM_READWRITE, 0, 0, &stream) != S_OK) return 73;
    if (stream->lpVtbl->Write(stream, payload, sizeof(payload), &count) != S_OK || count != sizeof(payload)) return 74;
    if (stream->lpVtbl->SetSize(stream, 100) != S_OK) return 75;
    if (stream->lpVtbl->Stat(stream, &stat, STATFLAG_DEFAULT) != S_OK || stat.cbSize != 100) return 76;
    if (stat.pwcsName) CoTaskMemFree(stat.pwcsName);
    if (stream->lpVtbl->SetSize(stream, 4200) != S_OK) return 77;
    if (stream->lpVtbl->Stat(stream, &stat, STATFLAG_DEFAULT) != S_OK || stat.cbSize != 4200) return 78;
    if (stat.pwcsName) CoTaskMemFree(stat.pwcsName);
    if (stream->lpVtbl->SetSize(stream, 100) != S_OK) return 79;
    stream->lpVtbl->Release(stream);
    root->lpVtbl->Release(root);
    if (StgOpenStorage(path, 0, STGM_READ, 0, 0, &root) != S_OK) return 80;
    wide(name, "s35");
    if (root->lpVtbl->OpenStream(root, name, 0, STGM_READ, 0, &stream) != S_OK) return 81;
    stream->lpVtbl->Release(stream);
    root->lpVtbl->Release(root);
    return 0;
}

static unsigned int fmt_v4_test(void) {
    static const GUID iid_storage = {0x0b, 0, 0, {0xc0,0,0,0,0,0,0,0x46}};
    WCHAR path[64];
    WCHAR user_type[64];
    WCHAR *read_type = 0;
    STGOPTIONS options = {1, 0, 4096, 0};
    IStorage *root = 0;
    u32 format = 0;
    wide(path, "C:\\olecf-v4.cfb");
    wide(user_type, "Xenora Document");
    if (StgCreateStorageEx(path, STGM_CREATE | STGM_READWRITE, 5, 0, &options, 0, &iid_storage, &root) != S_OK || !root) return 90;
    if (WriteFmtUserTypeStg(root, 3, user_type) != S_OK) return 91;
    if (ReadFmtUserTypeStg(root, &format, &read_type) != S_OK || format != 3 || !read_type) return 92;
    if (!wide_equal(read_type, user_type)) return 93;
    CoTaskMemFree(read_type);
    root->lpVtbl->Release(root);
    if (StgOpenStorageEx(path, STGM_READ, 5, 0, 0, 0, &iid_storage, &root) != S_OK || !root) return 94;
    root->lpVtbl->Release(root);
    return 0;
}

static unsigned int negative_test(void) {
    static const char zeros[128] = {0};
    WCHAR path[64];
    IStorage *root = 0;
    DWORD written = 0;
    HANDLE file;
    wide(path, "C:\\olecf-corrupt.cfb");
    file = CreateFileA("C:\\olecf-corrupt.cfb", GENERIC_WRITE, 0, 0, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0);
    if (file == (HANDLE)(u64)0xffffffffffffffffull) return 60;
    if (!WriteFile(file, zeros, sizeof(zeros), &written, 0)) return 61;
    CloseHandle(file);
    if (StgIsStorageFile(path) != S_FALSE) return 62;
    if (StgOpenStorage(path, 0, STGM_READWRITE, 0, 0, &root) != STG_E_INVALIDHEADER) return 63;
    wide(path, "C:\\olecf-missing.cfb");
    if (StgOpenStorage(path, 0, STGM_READWRITE, 0, 0, &root) != STG_E_FILENOTFOUND) return 64;
    wide(path, "C:\\olecf-test.cfb");
    if (StgCreateDocfile(path, STGM_READWRITE, 0, &root) != STG_E_FILEALREADYEXISTS) return 65;
    if (StgOpenStorage(path, 0, STGM_READ, 0, 0, &root) != S_OK) return 66;
    {
        WCHAR name[80];
        IStream *stream = 0;
        unsigned int i;
        wide(name, "abcdefghijklmnopqrstuvwxyzabcdef");
        if (root->lpVtbl->CreateStream(root, name, STGM_READWRITE, 0, 0, &stream) != STG_E_ACCESSDENIED) return 67;
        root->lpVtbl->Release(root);
        if (StgOpenStorage(path, 0, STGM_READWRITE, 0, 0, &root) != S_OK) return 68;
        for (i = 0; i < 32; i++) name[i] = (WCHAR)('a' + (i % 26));
        name[32] = 0;
        if (root->lpVtbl->CreateStream(root, name, STGM_READWRITE, 0, 0, &stream) != STG_E_INVALIDNAME) return 69;
        root->lpVtbl->Release(root);
    }
    return 0;
}

void entry(void) {
    for (unsigned int i = 0; i < sizeof(payload); i++) payload[i] = (unsigned char)((i * 29u + i / 7u) & 0xffu);
    unsigned int code = file_storage_test();
    if (!code) code = transaction_test();
    if (!code) code = memory_test();
    if (!code) code = tree_threshold_test();
    if (!code) code = fmt_v4_test();
    if (!code) code = negative_test();
    exit_code(code);
}
