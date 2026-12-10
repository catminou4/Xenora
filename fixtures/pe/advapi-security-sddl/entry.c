// SPDX-License-Identifier: GPL-3.0-or-later
// Original synthetic Win64 ABI witness, using public Microsoft Learn declarations.
// See MS-DTYP sections 2.4.2, 2.4.4, 2.4.5 and 2.4.6; sddl.h and securitybaseapi.h.
typedef unsigned int U32;
typedef unsigned short U16;
typedef unsigned char U8;
typedef unsigned long long Handle;
typedef __WCHAR_TYPE__ Wide;
typedef struct { U32 low; int high; } Luid;
typedef struct { Luid luid; U32 attributes; } Privilege;
typedef struct { U32 count; Privilege privilege; } TokenPrivileges;
typedef struct { void *sid; U32 attributes; } SidAndAttributes;
typedef struct { U32 count; SidAndAttributes first; } TokenGroups;
typedef struct { U32 read, write, execute, all; } Mapping;
typedef struct {
    U8 revision, reserved;
    U16 control;
    void *owner, *group, *sacl, *dacl;
} AbsoluteSd;
typedef struct { U32 count, control; Privilege privilege; } PrivilegeSet;
typedef struct { U8 revision, reserved; U16 size, count, reserved2; } Acl;
typedef struct { U8 type, flags; U16 size; U32 mask; U8 sid[12]; } Ace;
#define IMPORT __declspec(dllimport)
IMPORT int ConvertStringSecurityDescriptorToSecurityDescriptorW(const Wide *, U32, void **, U32 *);
IMPORT int ConvertSecurityDescriptorToStringSecurityDescriptorW(void *, U32, U32, Wide **, U32 *);
IMPORT int GetSecurityDescriptorOwner(void *, void **, int *);
IMPORT int GetSecurityDescriptorDacl(void *, int *, void **, int *);
IMPORT int GetSecurityDescriptorSacl(void *, int *, void **, int *);
IMPORT U32 GetSecurityDescriptorLength(void *);
IMPORT int InitializeSecurityDescriptor(void *, U32);
IMPORT int AllocateAndInitializeSid(const U8 *, U8, U32, U32, U32, U32, U32, U32, U32, U32, void **);
IMPORT void *FreeSid(void *);
IMPORT int InitializeAcl(void *, U32, U32);
IMPORT int AddAccessDeniedAceEx(void *, U32, U32, U32, void *);
IMPORT int AddAccessAllowedAceEx(void *, U32, U32, U32, void *);
IMPORT int AddMandatoryAce(void *, U32, U32, U32, void *);
IMPORT int SetSecurityDescriptorDacl(void *, int, void *, int);
IMPORT int SetSecurityDescriptorSacl(void *, int, void *, int);
IMPORT int MakeSelfRelativeSD(void *, void *, U32 *);
IMPORT int MakeAbsoluteSD(void *, void *, U32 *, void *, U32 *, void *, U32 *, void *, U32 *, void *, U32 *);
IMPORT int OpenProcessToken(Handle, U32, Handle *);
IMPORT int GetTokenInformation(Handle, U32, void *, U32, U32 *);
IMPORT int LookupPrivilegeValueW(const Wide *, const Wide *, Luid *);
IMPORT int AdjustTokenPrivileges(Handle, int, TokenPrivileges *, U32, TokenPrivileges *, U32 *);
IMPORT int CreateRestrictedToken(Handle, U32, U32, SidAndAttributes *, U32, Privilege *, U32, SidAndAttributes *, Handle *);
IMPORT int IsTokenRestricted(Handle);
IMPORT int DuplicateTokenEx(Handle, U32, void *, U32, U32, Handle *);
IMPORT int OpenThreadToken(Handle, U32, int, Handle *);
IMPORT int SetThreadToken(Handle *, Handle);
IMPORT int ImpersonateLoggedOnUser(Handle);
IMPORT int RevertToSelf(void);
IMPORT int AccessCheck(void *, Handle, U32, Mapping *, PrivilegeSet *, U32 *, U32 *, int *);
IMPORT U32 GetLengthSid(void *);
IMPORT int EqualSid(void *, void *);
IMPORT int IsValidSid(void *);
IMPORT int GetAce(void *, U32, void **);
IMPORT int ConvertStringSidToSidW(const Wide *, void **);
IMPORT int SetTokenInformation(Handle, U32, void *, U32);
IMPORT U32 SetNamedSecurityInfoW(Wide *, U32, U32, void *, void *, void *, void *);
IMPORT U32 GetNamedSecurityInfoW(Wide *, U32, U32, void **, void **, void **, void **, void **);
IMPORT U32 GetSecurityInfo(Handle, U32, U32, void **, void **, void **, void **, void **);
IMPORT U32 RegCreateKeyExW(Handle, const Wide *, U32, Wide *, U32, U32, void *, Handle *, U32 *);
IMPORT U32 RegCloseKey(Handle);
IMPORT Handle CreateFileW(const Wide *, U32, U32, void *, U32, U32, Handle);
IMPORT Handle GetCurrentProcess(void);
IMPORT Handle GetCurrentThread(void);
IMPORT U32 GetLastError(void);
IMPORT void *LocalFree(void *);
IMPORT int CloseHandle(Handle);
IMPORT Handle CreateThread(void *, Handle, U32 (*)(void *), void *, U32, U32 *);
IMPORT U32 WaitForSingleObject(Handle, U32);
IMPORT int GetExitCodeThread(Handle, U32 *);
IMPORT __declspec(noreturn) void ExitProcess(U32);

#define CHECK(number, condition) do { if (!(condition)) ExitProcess(number); } while (0)
enum { TOKEN_QUERY = 8, TOKEN_ALL = 0xf01ff, INVALID_PARAMETER = 87,
       INSUFFICIENT_BUFFER = 122, NO_TOKEN = 1008, INVALID_HANDLE = 6,
       NOT_ALL_ASSIGNED = 1300, MAXIMUM_ALLOWED = 0x02000000 };

static void *compile(const Wide *text, U32 failure) {
    void *descriptor = 0;
    U32 length = 0;
    CHECK(failure, ConvertStringSecurityDescriptorToSecurityDescriptorW(text, 1, &descriptor, &length));
    CHECK(failure, descriptor && length >= 20 && GetSecurityDescriptorLength(descriptor) == length);
    return descriptor;
}

static void sddl_round_trip(void) {
    void *descriptor = compile(L"O:SYG:BAD:P(D;;0x2;;;WD)(A;;0x1;;;AU)S:(ML;;NW;;;HI)", 1);
    void *owner = 0, *acl = 0;
    int present = 0, defaulted = 1;
    CHECK(2, GetSecurityDescriptorOwner(descriptor, &owner, &defaulted) && owner && !defaulted);
    CHECK(3, GetLengthSid(owner) == 12 && IsValidSid(owner));
    void *system = 0;
    CHECK(4, ConvertStringSidToSidW(L"S-1-5-18", &system) && EqualSid(owner, system));
    CHECK(5, !LocalFree(system));
    CHECK(6, GetSecurityDescriptorDacl(descriptor, &present, &acl, &defaulted) && present && acl);
    CHECK(7, ((Acl *)acl)->revision == 2 && ((Acl *)acl)->count == 2);
    Ace *ace = 0;
    CHECK(8, GetAce(acl, 0, (void **)&ace) && ace->type == 1 && ace->mask == 2);
    CHECK(9, GetAce(acl, 1, (void **)&ace) && ace->type == 0 && ace->mask == 1);
    CHECK(10, GetSecurityDescriptorSacl(descriptor, &present, &acl, &defaulted) && present && acl);
    CHECK(11, ((Acl *)acl)->count == 1 && GetAce(acl, 0, (void **)&ace));
    CHECK(12, ace->type == 17 && ace->mask == 1 && ace->sid[1] == 1
        && ace->sid[7] == 16 && ace->sid[8] == 0 && ace->sid[9] == 0x30);
    Wide *formatted = 0;
    U32 chars = 0;
    CHECK(13, ConvertSecurityDescriptorToStringSecurityDescriptorW(descriptor, 1, 15, &formatted, &chars));
    CHECK(14, formatted && chars && formatted[chars - 1] == 0);
    void *again = compile(formatted, 15);
    CHECK(16, GetSecurityDescriptorLength(again) == GetSecurityDescriptorLength(descriptor));
    CHECK(17, !LocalFree(again) && !LocalFree(formatted) && !LocalFree(descriptor));
    void *invalid = 0;
    CHECK(18, !ConvertStringSecurityDescriptorToSecurityDescriptorW(L"D:(A;;ZZ;;;WD)", 1, &invalid, 0)
        && GetLastError() == INVALID_PARAMETER);
}

static void absolute_relative(void) {
    static const U8 world_authority[6] = {0, 0, 0, 0, 0, 1};
    static const U8 label_authority[6] = {0, 0, 0, 0, 0, 16};
    void *world = 0, *high = 0;
    CHECK(20, AllocateAndInitializeSid(world_authority, 1, 0, 0, 0, 0, 0, 0, 0, 0, &world));
    CHECK(21, AllocateAndInitializeSid(label_authority, 1, 0x3000, 0, 0, 0, 0, 0, 0, 0, &high));
    AbsoluteSd absolute;
    U32 dacl[24], sacl[24], blob[64], dacl_copy[24], sacl_copy[24];
    CHECK(22, InitializeSecurityDescriptor(&absolute, 1));
    CHECK(23, InitializeAcl(dacl, sizeof dacl, 2) && InitializeAcl(sacl, sizeof sacl, 2));
    CHECK(24, AddAccessDeniedAceEx(dacl, 2, 0, 2, world));
    CHECK(25, AddAccessAllowedAceEx(dacl, 2, 0, 1, world));
    CHECK(26, AddMandatoryAce(sacl, 2, 0, 1, high));
    CHECK(27, SetSecurityDescriptorDacl(&absolute, 1, dacl, 0)
        && SetSecurityDescriptorSacl(&absolute, 1, sacl, 0));
    U32 size = 1;
    CHECK(28, !MakeSelfRelativeSD(&absolute, blob, &size) && GetLastError() == INSUFFICIENT_BUFFER);
    CHECK(29, size >= 96 && size <= sizeof blob);
    CHECK(30, MakeSelfRelativeSD(&absolute, blob, &size));
    CHECK(31, GetSecurityDescriptorLength(blob) == size);
    AbsoluteSd copy;
    U32 abs_size = sizeof copy, dacl_size = sizeof dacl_copy, sacl_size = sizeof sacl_copy;
    U32 owner_size = 0, group_size = 0;
    CHECK(32, MakeAbsoluteSD(blob, &copy, &abs_size, dacl_copy, &dacl_size,
          sacl_copy, &sacl_size, 0, &owner_size, 0, &group_size));
    CHECK(33, abs_size == sizeof copy && !(copy.control & 0x8000) && copy.dacl == dacl_copy
          && copy.sacl == sacl_copy && ((Acl *)copy.dacl)->count == 2);
    CHECK(34, !FreeSid(world) && !FreeSid(high));
}

static void access_result(void *descriptor, Handle token, U32 desired, U32 granted, int allowed, U32 code) {
    Mapping mapping = {1, 2, 4, 7};
    PrivilegeSet privileges;
    U32 length = sizeof privileges, actual = ~0u;
    int status = -1;
    CHECK(code, AccessCheck(descriptor, token, desired, &mapping, &privileges, &length, &actual, &status));
    CHECK(code, actual == granted && status == allowed);
}

typedef struct { Handle restricted, ordinary; } Worker;
static U32 worker(void *argument) {
    const Worker *params = argument;
    Handle thread_token = 0;
    CHECK(50, !OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &thread_token)
        && GetLastError() == NO_TOKEN);
    CHECK(51, SetThreadToken(0, params->restricted));
    CHECK(52, OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &thread_token));
    // These descriptors name independent synthetic guest trustees. A restricted
    // token must satisfy both the normal trustee list and its restricted list.
    void *descriptor = compile(L"O:SYG:BAD:(D;;0x4;;;WD)(A;;0x3;;;WD)(A;;0x3;;;RC)S:(ML;;NW;;;ME)", 53);
    access_result(descriptor, thread_token, 1, 1, 1, 54);
    access_result(descriptor, thread_token, 2, 0, 0, 55);
    access_result(descriptor, thread_token, 4, 0, 0, 56);
    access_result(descriptor, thread_token, MAXIMUM_ALLOWED, 1, 1, 57);
    CHECK(58, !LocalFree(descriptor));
    descriptor = compile(L"O:SYG:BAD:(A;;0x1;;;WD)", 59);
    access_result(descriptor, thread_token, 1, 0, 0, 60);
    CHECK(61, !LocalFree(descriptor) && CloseHandle(thread_token) && RevertToSelf());
    CHECK(62, !OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &thread_token)
        && GetLastError() == NO_TOKEN);
    CHECK(63, ImpersonateLoggedOnUser(params->ordinary));
    CHECK(64, OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &thread_token));
    descriptor = compile(L"O:SYG:BAD:(D;;0x4;;;WD)(A;;0x3;;;WD)(A;;0x3;;;RC)S:(ML;;NW;;;ME)", 65);
    access_result(descriptor, thread_token, 2, 2, 1, 66);
    CHECK(67, !LocalFree(descriptor) && CloseHandle(thread_token) && RevertToSelf());
    return 0;
}

static void tokens(void) {
    Handle token = 0;
    CHECK(36, OpenProcessToken(GetCurrentProcess(), TOKEN_ALL, &token) && token);
    U32 needed = 0, buffer[128];
    CHECK(37, !GetTokenInformation(token, 1, 0, 0, &needed) && GetLastError() == INSUFFICIENT_BUFFER);
    CHECK(38, needed >= sizeof(SidAndAttributes) + 12 && needed <= sizeof buffer);
    CHECK(39, GetTokenInformation(token, 1, buffer, sizeof buffer, &needed));
    CHECK(40, IsValidSid(((SidAndAttributes *)buffer)->sid));
    CHECK(41, GetTokenInformation(token, 2, buffer, sizeof buffer, &needed)
        && ((TokenGroups *)buffer)->count && IsValidSid(((TokenGroups *)buffer)->first.sid));
    CHECK(42, GetTokenInformation(token, 25, buffer, sizeof buffer, &needed)
        && IsValidSid(((SidAndAttributes *)buffer)->sid));
    CHECK(43, GetTokenInformation(token, 20, buffer, sizeof buffer, &needed) && needed == 4);
    TokenPrivileges change, previous;
    change.count = 1;
    change.privilege.attributes = 2;
    CHECK(44, LookupPrivilegeValueW(0, L"SeTakeOwnershipPrivilege", &change.privilege.luid));
    CHECK(45, AdjustTokenPrivileges(token, 0, &change, sizeof previous, &previous, &needed)
        && GetLastError() == 0 && previous.count == 1 && !(previous.privilege.attributes & 2));
    CHECK(46, LookupPrivilegeValueW(0, L"SeDebugPrivilege", &change.privilege.luid));
    CHECK(47, AdjustTokenPrivileges(token, 0, &change, 0, 0, 0) && GetLastError() == NOT_ALL_ASSIGNED);
    SidAndAttributes restricting = {0, 0};
    CHECK(48, ConvertStringSidToSidW(L"S-1-5-12", &restricting.sid));
    Handle restricted = 0, impersonation = 0, ordinary = 0;
    CHECK(49, CreateRestrictedToken(token, 0, 0, 0, 0, 0, 1, &restricting, &restricted)
        && IsTokenRestricted(restricted) && !LocalFree(restricting.sid));
    CHECK(68, DuplicateTokenEx(restricted, TOKEN_ALL, 0, 2, 2, &impersonation));
    CHECK(69, DuplicateTokenEx(token, TOKEN_ALL, 0, 2, 2, &ordinary));
    SidAndAttributes low = {0, 0x20};
    CHECK(75, ConvertStringSidToSidW(L"S-1-16-4096", &low.sid));
    CHECK(76, SetTokenInformation(impersonation, 25, &low,
          sizeof low + GetLengthSid(low.sid)) && !LocalFree(low.sid));
    Worker params = {impersonation, ordinary};
    Handle thread = CreateThread(0, 0, worker, &params, 0, 0);
    CHECK(70, thread && WaitForSingleObject(thread, ~0u) == 0);
    U32 exit_code = ~0u;
    CHECK(71, GetExitCodeThread(thread, &exit_code) && exit_code == 0 && CloseHandle(thread));
    Handle unexpected = 0;
    CHECK(72, !OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &unexpected) && GetLastError() == NO_TOKEN);
    CHECK(73, CloseHandle(impersonation) && CloseHandle(ordinary) && CloseHandle(restricted) && CloseHandle(token));
    CHECK(74, !CloseHandle(token) && GetLastError() == INVALID_HANDLE);
    CHECK(77, !OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, 0));
    CHECK(78, !OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, (Handle *)0x1234));
}

static void check_named_acl(Acl *acl, U32 failure) {
    Ace *ace = 0;
    CHECK(failure, acl && acl->count == 1 && GetAce(acl, 0, (void **)&ace));
    CHECK(failure, ace->type == 0 && ace->mask == 3 && ace->sid[7] == 1 && ace->sid[8] == 0);
}

static void objects(void) {
    // Paths are resolved only by the bounded synthetic guest runtime.
    static Wide key_name[] = L"CURRENT_USER\\Software\\XenoraSecurityWitness";
    static Wide protected_name[] = L"MACHINE";
    static Wide file_name[] = L"C:\\xenora-security-witness.txt";
    Handle key = 0;
    U32 disposition = 0;
    CHECK(80, RegCreateKeyExW(0xffffffff80000001ull, L"Software\\XenoraSecurityWitness", 0,
          0, 0, 0x000f003f, 0, &key, &disposition) == 0 && key);
    Handle file = CreateFileW(file_name, 0xc0000000u, 0, 0, 2, 0x80, 0);
    CHECK(81, file != ~0ull && file);
    void *source = compile(L"D:(A;;0x3;;;WD)", 82);
    void *acl = 0;
    int present, defaulted;
    CHECK(83, GetSecurityDescriptorDacl(source, &present, &acl, &defaulted) && present && acl);
    CHECK(84, SetNamedSecurityInfoW(key_name, 4, 4, 0, 0, acl, 0) == 0);
    CHECK(85, SetNamedSecurityInfoW(file_name, 1, 4, 0, 0, acl, 0) == 0);
    CHECK(86, SetNamedSecurityInfoW(protected_name, 4, 4, 0, 0, acl, 0) == 5);
    CHECK(87, !LocalFree(source));
    void *descriptor = 0;
    Acl *readback = 0;
    CHECK(88, GetNamedSecurityInfoW(key_name, 4, 4, 0, 0, (void **)&readback, 0, &descriptor) == 0);
    check_named_acl(readback, 89);
    CHECK(90, !LocalFree(descriptor));
    CHECK(91, GetNamedSecurityInfoW(file_name, 1, 4, 0, 0, (void **)&readback, 0, &descriptor) == 0);
    check_named_acl(readback, 92);
    CHECK(93, !LocalFree(descriptor));
    CHECK(94, GetSecurityInfo(file, 1, 4, 0, 0, (void **)&readback, 0, &descriptor) == 0);
    check_named_acl(readback, 95);
    CHECK(96, !LocalFree(descriptor));
    CHECK(97, GetSecurityInfo(key, 4, 4, 0, 0, (void **)&readback, 0, &descriptor) == 0);
    check_named_acl(readback, 98);
    CHECK(99, !LocalFree(descriptor));
    CHECK(100, CloseHandle(file) && RegCloseKey(key) == 0);
}

void entry(void) {
    sddl_round_trip();
    absolute_relative();
    tokens();
    objects();
    ExitProcess(0);
}
