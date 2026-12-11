// SPDX-License-Identifier: GPL-3.0-or-later
//
// Original freestanding x86-64 guest witness for the shlwapi.dll,
// kernelbase.dll (PathCch) and shell32.dll path surface. Every path lives in
// the synthetic C: drive; nothing reads or writes a host directory. The
// expectations are the public Microsoft Learn contracts: CommandLineToArgvW's
// 2n/2n+1 backslash rules, the documented KNOWNFOLDERID and CSIDL values, the
// PathCch HRESULT contracts and the Win32 directory-creation status codes.
// The guest exits with a distinct nonzero status for the first failed check.

typedef unsigned short WCHAR;
typedef unsigned int DWORD;
typedef int HRESULT;
typedef long long LONGLONG;
typedef void *HANDLE;
typedef void *HWND;

#define IMPORT __declspec(dllimport)

IMPORT void __stdcall ExitProcess(unsigned int code);
IMPORT DWORD __stdcall GetLastError(void);
IMPORT HANDLE __stdcall CreateFileW(
    const WCHAR *path, DWORD access, DWORD share, void *security,
    DWORD disposition, DWORD flags, HANDLE template_file);
IMPORT int __stdcall CloseHandle(HANDLE handle);
IMPORT HANDLE __stdcall LocalFree(HANDLE block);

IMPORT WCHAR **__stdcall CommandLineToArgvW(const WCHAR *line, int *count);
IMPORT HRESULT __stdcall SHGetKnownFolderPath(
    const unsigned char *id, DWORD flags, HANDLE token, WCHAR **path);
IMPORT HRESULT __stdcall SHGetFolderPathW(
    HWND window, int csidl, HANDLE token, DWORD flags, WCHAR *path);
IMPORT DWORD __stdcall SHCreateDirectoryExW(
    HWND window, const WCHAR *path, void *security);
IMPORT void __stdcall CoTaskMemFree(void *block);

IMPORT WCHAR *__stdcall PathCombineW(
    WCHAR *destination, const WCHAR *directory, const WCHAR *file);
IMPORT WCHAR *__stdcall PathCanonicalizeW(WCHAR *destination, const WCHAR *path);
IMPORT WCHAR *__stdcall PathFindExtensionW(const WCHAR *path);
IMPORT int __stdcall PathRenameExtensionW(WCHAR *path, const WCHAR *extension);
IMPORT int __stdcall PathFileExistsW(const WCHAR *path);
IMPORT int __stdcall PathIsDirectoryW(const WCHAR *path);
IMPORT int __stdcall StrCmpICW(const WCHAR *first, const WCHAR *second);
IMPORT WCHAR *__stdcall StrStrIW(const WCHAR *haystack, const WCHAR *needle);
IMPORT int __stdcall StrToInt64ExW(const WCHAR *text, DWORD flags, LONGLONG *value);

IMPORT HRESULT __stdcall PathCchCombineEx(
    WCHAR *destination, unsigned long capacity, const WCHAR *base,
    const WCHAR *more, unsigned long flags);

#define CHECK(code, condition) \
    do {                       \
        if (!(condition))      \
            ExitProcess(code); \
    } while (0)

#define KF_FLAG_CREATE 0x00008000u
#define CSIDL_APPDATA 0x001au
#define CSIDL_FLAG_CREATE 0x00008000u
#define STIF_SUPPORT_HEX 1u
#define PATHCCH_E_FILENAME_TOO_LONG 0x800700ceu
#define E_INVALIDARG 0x80070057u

/// FOLDERID_SavedGames = {4C5C32FF-BB9D-43B0-B5B4-2D72E54EAAA4}.
static const unsigned char SAVED_GAMES[16] = {
    0xff, 0x32, 0x5c, 0x4c, 0x9d, 0xbb, 0xb0, 0x43,
    0xb5, 0xb4, 0x2d, 0x72, 0xe5, 0x4e, 0xaa, 0xa4,
};

static int equal(const WCHAR *first, const WCHAR *second) {
    if (first == 0 || second == 0)
        return 0;
    while (*first != 0 && *second != 0) {
        if (*first != *second)
            return 0;
        first++;
        second++;
    }
    return *first == 0 && *second == 0;
}

static void check_arguments(void) {
    int count = 0;
    WCHAR **arguments = CommandLineToArgvW(L"prog.exe \"a b\" c", &count);
    CHECK(1, arguments != 0);
    CHECK(2, count == 3);
    CHECK(3, equal(arguments[0], L"prog.exe"));
    CHECK(4, equal(arguments[1], L"a b"));
    CHECK(5, equal(arguments[2], L"c"));
    CHECK(6, LocalFree(arguments) == 0);
    // One backslash before a quote makes the quote literal and keeps the
    // argument open; two backslashes become one literal backslash.
    arguments = CommandLineToArgvW(L"p \"b\\\"c\"", &count);
    CHECK(7, arguments != 0);
    CHECK(8, count == 2);
    CHECK(9, equal(arguments[1], L"b\"c"));
    CHECK(10, LocalFree(arguments) == 0);
    arguments = CommandLineToArgvW(L"p \"b\\\\\"c", &count);
    CHECK(11, arguments != 0);
    CHECK(12, count == 2);
    CHECK(13, equal(arguments[1], L"b\\c"));
    CHECK(14, LocalFree(arguments) == 0);
    // The program name keeps its spaces when it is quoted.
    arguments = CommandLineToArgvW(L"\"C:\\Program Files\\game.exe\" x", &count);
    CHECK(15, arguments != 0);
    CHECK(16, count == 2);
    CHECK(17, equal(arguments[0], L"C:\\Program Files\\game.exe"));
    CHECK(18, LocalFree(arguments) == 0);
}

static void check_known_folders(void) {
    WCHAR *path = 0;
    CHECK(20, SHGetKnownFolderPath(SAVED_GAMES, KF_FLAG_CREATE, 0, &path) == 0);
    CHECK(21, path != 0);
    CHECK(22, StrCmpICW(path, L"C:\\Users\\Player\\Saved Games") == 0);
    CHECK(23, PathFileExistsW(path) != 0);
    CHECK(24, PathIsDirectoryW(path) != 0);
    CoTaskMemFree(path);
    // An unknown KNOWNFOLDERID is rejected and leaves the output cleared.
    {
        static const unsigned char unknown[16] = {
            0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11,
            0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x11,
        };
        path = (WCHAR *)1;
        CHECK(25, (unsigned)SHGetKnownFolderPath(unknown, 0, 0, &path) == E_INVALIDARG);
        CHECK(26, path == 0);
        CHECK(27, (unsigned)SHGetKnownFolderPath(SAVED_GAMES, 0, 0, 0) == 0x80004003u);
    }
    // SHGetFolderPath maps the documented CSIDL values into a MAX_PATH buffer.
    {
        WCHAR buffer[260];
        CHECK(
            28,
            SHGetFolderPathW(0, CSIDL_FLAG_CREATE | CSIDL_APPDATA, 0, 0, buffer) == 0);
        CHECK(29, StrCmpICW(buffer, L"C:\\Users\\Player\\AppData\\Roaming") == 0);
        CHECK(30, PathIsDirectoryW(buffer) != 0);
        CHECK(
            31,
            (unsigned)SHGetFolderPathW(0, 0x7777, 0, 0, buffer) == E_INVALIDARG);
    }
}

static void check_directories(void) {
    CHECK(40, SHCreateDirectoryExW(0, L"c:\\xenora\\fixture", 0) == 0);
    CHECK(41, PathIsDirectoryW(L"c:\\xenora\\fixture") != 0);
    CHECK(42, SHCreateDirectoryExW(0, L"c:\\xenora\\fixture", 0) == 183);
    {
        HANDLE handle = CreateFileW(
            L"c:\\xenora\\fixture\\file.txt", 0x40000000u, 0, 0, 1, 0, 0);
        CHECK(43, handle != 0);
        CloseHandle(handle);
        CHECK(44, PathFileExistsW(L"c:\\xenora\\fixture\\file.txt") != 0);
        CHECK(45, PathIsDirectoryW(L"c:\\xenora\\fixture\\file.txt") == 0);
        CHECK(46, SHCreateDirectoryExW(0, L"c:\\xenora\\fixture\\file.txt", 0) == 80);
    }
    CHECK(47, SHCreateDirectoryExW(0, 0, 0) == 161);
}

static void check_lexical_paths(void) {
    WCHAR buffer[260];
    CHECK(50, PathCombineW(buffer, L"c:\\games", L"save.dat") != 0);
    CHECK(51, equal(buffer, L"c:\\games\\save.dat"));
    CHECK(52, PathCanonicalizeW(buffer, L"c:\\a\\..\\..\\b") != 0);
    CHECK(53, equal(buffer, L"c:\\b"));
    CHECK(54, *PathFindExtensionW(L"save.dat") == L'.');
    CHECK(55, PathRenameExtensionW(buffer, L".sav") != 0);
    CHECK(56, equal(buffer, L"c:\\b.sav"));
    CHECK(57, PathCchCombineEx(buffer, 260, L"c:\\games", L"x.txt", 0) == 0);
    CHECK(58, equal(buffer, L"c:\\games\\x.txt"));
    // Without PATHCCH_ALLOW_LONG_PATHS the MAX_PATH limit refuses the answer.
    {
        static WCHAR name[300];
        int index;
        for (index = 0; index < 299; index++)
            name[index] = L'a';
        name[299] = 0;
        // A 1024-unit output buffer accepts the long path only with
        // PATHCCH_ALLOW_LONG_PATHS; the 260-unit shlwapi buffer never does.
        WCHAR long_buffer[1024];
        CHECK(
            59,
            (unsigned)PathCchCombineEx(long_buffer, 1024, L"c:\\", name, 0)
                == PATHCCH_E_FILENAME_TOO_LONG);
        CHECK(
            60,
            PathCchCombineEx(long_buffer, 1024, L"c:\\", name, 1u) == 0);
        CHECK(61, long_buffer[259] == L'a');
        CHECK(62, PathCombineW(buffer, L"c:\\", name) == 0);
        CHECK(63, GetLastError() == 206);
    }
}

static void check_strings(void) {
    static const WCHAR hello[] = L"Hello World";
    LONGLONG value = 0;
    CHECK(70, StrCmpICW(L"AbC", L"aBc") == 0);
    CHECK(71, StrStrIW(hello, L"WORLD") == hello + 6);
    CHECK(72, StrToInt64ExW(L"0x1F", STIF_SUPPORT_HEX, &value) != 0);
    CHECK(73, value == 31);
    CHECK(74, StrToInt64ExW(L"-42", 0, &value) != 0);
    CHECK(75, value == -42);
}

void entry(void) {
    check_arguments();
    check_known_folders();
    check_directories();
    check_lexical_paths();
    check_strings();
    ExitProcess(0);
}
