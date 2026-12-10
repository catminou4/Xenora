// SPDX-License-Identifier: GPL-3.0-or-later

// Original freestanding PE32+ witness for the advapi32 registry value types,
// value and key enumeration, key information, deletion and RegGetValue
// contracts. Built with native ARM64 clang and lld-link; no Windows SDK is
// used and every buffer is static.

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef u16 wide;
typedef long status;

#define IMPORT __declspec(dllimport)

#define HKCU 0xffffffff80000001ull
#define HKLM 0xffffffff80000002ull

#define KEY_SET_VALUE 0x0002u
#define KEY_CREATE_SUB_KEY 0x0004u
#define DELETE 0x00010000u
#define KEY_ENUMERATE_SUB_KEYS 0x0008u
#define KEY_READ 0x00020019u

#define REG_NONE 0u
#define REG_SZ 1u
#define REG_EXPAND_SZ 2u
#define REG_BINARY 3u
#define REG_DWORD 4u
#define REG_MULTI_SZ 7u
#define REG_QWORD 11u

#define RRF_RT_REG_NONE 0x00000001u
#define RRF_RT_REG_SZ 0x00000002u
#define RRF_RT_REG_EXPAND_SZ 0x00000004u
#define RRF_RT_REG_DWORD 0x00000010u
#define RRF_RT_REG_QWORD 0x00000040u
#define RRF_RT_ANY 0x0000ffffu
#define RRF_NOEXPAND 0x10000000u
#define RRF_ZEROONFAILURE 0x20000000u

#define FILE_NOT_FOUND 2
#define ACCESS_DENIED 5
#define INVALID_HANDLE 6
#define INVALID_PARAMETER 87
#define MORE_DATA 234
#define NO_MORE_ITEMS 259
#define UNSUPPORTED_TYPE 1630

#define CHECK(condition, code) do { if (!(condition)) ExitProcess(code); } while (0)

IMPORT status RegOpenKeyA(u64 key, const char *subkey, u64 *output);
IMPORT status RegOpenKeyW(u64 key, const wide *subkey, u64 *output);
IMPORT status RegOpenKeyExA(u64 key, const char *subkey, u32 reserved, u32 access,
                            u64 *output);
IMPORT status RegOpenKeyExW(u64 key, const wide *subkey, u32 reserved, u32 access,
                            u64 *output);
IMPORT status RegCreateKeyExA(u64 key, const char *subkey, u32 reserved,
                              char *class_name, u32 options, u32 access,
                              void *security, u64 *output, u32 *disposition);
IMPORT status RegCreateKeyExW(u64 key, const wide *subkey, u32 reserved,
                              wide *class_name, u32 options, u32 access,
                              void *security, u64 *output, u32 *disposition);
IMPORT status RegSetValueExA(u64 key, const char *name, u32 reserved, u32 type,
                             const void *data, u32 size);
IMPORT status RegSetValueExW(u64 key, const wide *name, u32 reserved, u32 type,
                             const void *data, u32 size);
IMPORT status RegSetKeyValueA(u64 key, const char *subkey, const char *name,
                              u32 type, const void *data, u32 size);
IMPORT status RegSetKeyValueW(u64 key, const wide *subkey, const wide *name,
                              u32 type, const void *data, u32 size);
IMPORT status RegQueryValueExA(u64 key, const char *name, u32 *reserved,
                               u32 *type, void *data, u32 *size);
IMPORT status RegQueryValueExW(u64 key, const wide *name, u32 *reserved,
                               u32 *type, void *data, u32 *size);
IMPORT status RegGetValueA(u64 key, const char *subkey, const char *value,
                           u32 flags, u32 *type, void *data, u32 *size);
IMPORT status RegGetValueW(u64 key, const wide *subkey, const wide *value,
                           u32 flags, u32 *type, void *data, u32 *size);
IMPORT status RegEnumValueA(u64 key, u32 index, char *name, u32 *name_size,
                            u32 *reserved, u32 *type, void *data, u32 *size);
IMPORT status RegEnumValueW(u64 key, u32 index, wide *name, u32 *name_size,
                            u32 *reserved, u32 *type, void *data, u32 *size);
IMPORT status RegEnumKeyExW(u64 key, u32 index, wide *name, u32 *name_size,
                            u32 *reserved, wide *class_name, u32 *class_size,
                            u64 *last_write);
IMPORT status RegQueryInfoKeyA(u64 key, char *class_name, u32 *class_size,
                               u32 *reserved, u32 *subkeys, u32 *max_subkey,
                               u32 *max_class, u32 *values, u32 *max_value_name,
                               u32 *max_value_len, u32 *security, u64 *last_write);
IMPORT status RegQueryInfoKeyW(u64 key, wide *class_name, u32 *class_size,
                               u32 *reserved, u32 *subkeys, u32 *max_subkey,
                               u32 *max_class, u32 *values, u32 *max_value_name,
                               u32 *max_value_len, u32 *security, u64 *last_write);
IMPORT status RegDeleteValueA(u64 key, const char *name);
IMPORT status RegDeleteValueW(u64 key, const wide *name);
IMPORT status RegDeleteKeyA(u64 key, const char *subkey);
IMPORT status RegDeleteKeyW(u64 key, const wide *subkey);
IMPORT status RegDeleteKeyExA(u64 key, const char *subkey, u32 sam, u32 reserved);
IMPORT status RegDeleteKeyExW(u64 key, const wide *subkey, u32 sam, u32 reserved);
IMPORT status RegDeleteTreeA(u64 key, const char *subkey);
IMPORT status RegDeleteTreeW(u64 key, const wide *subkey);
IMPORT status RegFlushKey(u64 key);
IMPORT status RegCloseKey(u64 key);
IMPORT int SetEnvironmentVariableW(const wide *name, const wide *value);
IMPORT __declspec(noreturn) void ExitProcess(u32 status);

static wide out_w[1024];
static u8 out_a[2048];
static u8 read_a[2048];
static wide enum_name[64];
static char enum_name_a[64];

static int wide_equal(const wide *left, const wide *right) {
    while (*left != 0 || *right != 0) {
        if (*left != *right) {
            return 0;
        }
        left++;
        right++;
    }
    return 1;
}

static u32 wide_length(const wide *text) {
    u32 length = 0;
    while (text[length] != 0) {
        length++;
    }
    return length;
}

static int text_equal(const char *left, const char *right) {
    while (*left != 0 || *right != 0) {
        if (*left != *right) {
            return 0;
        }
        left++;
        right++;
    }
    return 1;
}

static int bytes_equal(const u8 *left, const u8 *right, u32 count) {
    for (u32 index = 0; index < count; index++) {
        if (left[index] != right[index]) {
            return 0;
        }
    }
    return 1;
}

static int all_zero(const u8 *bytes, u32 count) {
    for (u32 index = 0; index < count; index++) {
        if (bytes[index] != 0) {
            return 0;
        }
    }
    return 1;
}

static void fill(u8 *bytes, u32 count, u8 value) {
    for (u32 index = 0; index < count; index++) {
        bytes[index] = value;
    }
}

static void check_hklm_reads(void) {
    u64 key = 0;
    u32 type = 0;
    u32 size = 0;
    CHECK(RegOpenKeyExW(HKLM, L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
                        0, KEY_READ, &key) == 0, 100);
    CHECK(key != 0 && key != HKLM, 101);

    fill((u8 *)out_w, (u32)sizeof(out_w), 0xEE);
    size = (u32)sizeof(out_w);
    CHECK(RegQueryValueExW(key, L"ProductName", 0, &type, out_w, &size) == 0, 102);
    CHECK(type == REG_SZ, 103);
    CHECK(size == (u32)sizeof(L"Xenora Synthetic Windows"), 104);
    CHECK(wide_equal(out_w, L"Xenora Synthetic Windows"), 105);

    size = (u32)sizeof(out_w);
    CHECK(RegQueryValueExW(key, L"CurrentBuild", 0, &type, out_w, &size) == 0, 106);
    CHECK(type == REG_SZ && size == (u32)sizeof(L"19045"), 107);
    CHECK(wide_equal(out_w, L"19045"), 108);

    u32 build = 0;
    size = (u32)sizeof(build);
    CHECK(RegQueryValueExW(key, L"CurrentMajorVersionNumber", 0, &type, &build,
                           &size) == 0, 109);
    CHECK(type == REG_DWORD && size == 4 && build == 10, 110);

    u32 values = 0;
    CHECK(RegQueryInfoKeyW(key, 0, 0, 0, 0, 0, 0, &values, 0, 0, 0, 0) == 0, 111);
    CHECK(values == 11, 112);
    CHECK(RegCloseKey(key) == 0, 113);

    u64 root = 0;
    CHECK(RegOpenKeyExW(HKLM, 0, 0, KEY_READ, &root) == 0, 114);
    CHECK(root == HKLM, 115);

    // The machine root is addressable and enumerates its top-level keys.
    u32 root_subkeys = 0;
    u32 root_max_subkey = 0;
    CHECK(RegQueryInfoKeyW(root, 0, 0, 0, &root_subkeys, &root_max_subkey, 0, 0,
                           0, 0, 0, 0) == 0, 131);
    CHECK(root_subkeys == 2 && root_max_subkey == 8, 132);
    u32 root_name_size = 64;
    CHECK(RegEnumKeyExW(root, 0, enum_name, &root_name_size, 0, 0, 0, 0) == 0,
          133);
    CHECK(wide_equal(enum_name, L"HARDWARE") && root_name_size == 8, 134);
    root_name_size = 64;
    CHECK(RegEnumKeyExW(root, 1, enum_name, &root_name_size, 0, 0, 0, 0) == 0,
          135);
    CHECK(wide_equal(enum_name, L"SOFTWARE") && root_name_size == 8, 136);

    u64 hardware = 0;
    CHECK(RegOpenKeyExW(HKLM, L"HARDWARE\\DESCRIPTION", 0,
                        KEY_READ | KEY_ENUMERATE_SUB_KEYS, &hardware) == 0, 116);
    u32 name_size = 64;
    CHECK(RegEnumKeyExW(hardware, 0, enum_name, &name_size, 0, 0, 0, 0) == 0, 117);
    CHECK(wide_equal(enum_name, L"SYSTEM") && name_size == 6, 118);
    name_size = 64;
    CHECK(RegEnumKeyExW(hardware, 1, enum_name, &name_size, 0, 0, 0, 0) ==
              NO_MORE_ITEMS, 119);
    CHECK(RegCloseKey(hardware) == 0, 120);

    u64 software = 0;
    CHECK(RegOpenKeyExW(HKLM, L"SOFTWARE", 0,
                        KEY_READ | KEY_ENUMERATE_SUB_KEYS, &software) == 0, 121);
    name_size = 64;
    CHECK(RegEnumKeyExW(software, 0, enum_name, &name_size, 0, 0, 0, 0) == 0, 122);
    CHECK(wide_equal(enum_name, L"MICROSOFT") && name_size == 9, 123);
    u32 subkeys = 0;
    u32 max_subkey = 0;
    CHECK(RegQueryInfoKeyW(software, 0, 0, 0, &subkeys, &max_subkey, 0, 0, 0, 0,
                           0, 0) == 0, 124);
    CHECK(subkeys == 1 && max_subkey == 9, 125);
    CHECK(RegCloseKey(software) == 0, 126);

    u64 processor = 0;
    CHECK(RegOpenKeyExW(HKLM,
                        L"HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", 0,
                        KEY_READ, &processor) == 0, 127);
    size = (u32)sizeof(out_w);
    CHECK(RegQueryValueExW(processor, L"ProcessorNameString", 0, &type, out_w,
                           &size) == 0, 128);
    CHECK(type == REG_SZ && wide_equal(out_w, L"Xenora Synthetic Processor"), 129);
    CHECK(RegCloseKey(processor) == 0, 130);
}

static void check_hklm_readonly(void) {
    u64 key = 0;
    u32 dword = 0x12345678;
    CHECK(RegOpenKeyExW(HKLM, L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
                        0, KEY_READ, &key) == 0, 150);
    CHECK(RegSetValueExW(key, L"Witness", 0, REG_DWORD, &dword, 4) ==
              ACCESS_DENIED, 151);
    CHECK(RegDeleteValueW(key, L"ProductName") == ACCESS_DENIED, 152);
    CHECK(RegSetKeyValueW(key, 0, L"Witness", REG_DWORD, &dword, 4) ==
              ACCESS_DENIED, 153);
    CHECK(RegFlushKey(key) == 0, 154);
    CHECK(RegCloseKey(key) == 0, 155);

    u64 created = 0;
    u32 disposition = 0;
    CHECK(RegCreateKeyExW(HKLM, L"Software\\Xenora", 0, 0, 0,
                          KEY_READ | KEY_SET_VALUE, 0, &created,
                          &disposition) == ACCESS_DENIED, 156);
    CHECK(RegDeleteKeyW(HKLM, L"SOFTWARE") == ACCESS_DENIED, 157);
    CHECK(RegDeleteTreeW(HKLM, L"SOFTWARE") == ACCESS_DENIED, 158);
    CHECK(RegDeleteKeyExW(HKLM, L"SOFTWARE", 0, 0) == ACCESS_DENIED, 159);
}

static void check_current_user_round_trips(void) {
    u64 types = 0;
    u64 reopened = 0;
    u32 disposition = 0;
    u32 type = 0;
    u32 size = 0;
    CHECK(RegCreateKeyExW(HKCU, L"Software\\XenoraRegistry\\Types", 0, 0, 0,
                          KEY_READ | KEY_SET_VALUE, 0, &types, &disposition) == 0,
          200);
    CHECK(types != 0 && types != HKCU && disposition == 1, 201);
    disposition = 0;
    CHECK(RegCreateKeyExW(HKCU, L"software\\xenoraregistry\\types", 0, 0, 0,
                          KEY_READ, 0, &reopened, &disposition) == 0, 202);
    CHECK(reopened != 0 && reopened != types && disposition == 2, 203);

    // Wide string, read back wide and narrow.
    CHECK(RegSetValueExW(types, L"WideString", 0, REG_SZ,
                         L"Xenora Registry Witness",
                         (u32)sizeof(L"Xenora Registry Witness")) == 0, 204);
    size = (u32)sizeof(out_w);
    CHECK(RegQueryValueExW(types, L"widestring", 0, &type, out_w, &size) == 0, 205);
    CHECK(type == REG_SZ, 206);
    CHECK(size == (u32)sizeof(L"Xenora Registry Witness"), 207);
    CHECK(wide_equal(out_w, L"Xenora Registry Witness"), 208);
    size = (u32)sizeof(out_a);
    CHECK(RegQueryValueExA(types, "WIDESTRING", 0, &type, out_a, &size) == 0, 209);
    CHECK(type == REG_SZ && size == (u32)sizeof("Xenora Registry Witness"), 210);
    CHECK(bytes_equal(out_a, (const u8 *)"Xenora Registry Witness", size), 211);

    // Narrow string, read back wide.
    CHECK(RegSetValueExA(types, "NarrowString", 0, REG_SZ, "narrow witness",
                         (u32)sizeof("narrow witness")) == 0, 212);
    size = (u32)sizeof(out_w);
    CHECK(RegQueryValueExW(types, L"NARROWSTRING", 0, &type, out_w, &size) == 0, 213);
    CHECK(type == REG_SZ && size == (u32)sizeof(L"narrow witness"), 214);
    CHECK(wide_equal(out_w, L"narrow witness"), 215);
    size = (u32)sizeof(out_a);
    CHECK(RegQueryValueExA(types, "NARROWSTRING", 0, &type, out_a, &size) == 0,
          534);
    CHECK(type == REG_SZ && size == (u32)sizeof("narrow witness") &&
              bytes_equal(out_a, (const u8 *)"narrow witness", size), 535);

    // Expandable string stays raw through RegQueryValueEx and is expanded only
    // by RegGetValue without RRF_NOEXPAND.
    CHECK(SetEnvironmentVariableW(L"XENORA_REG_TEST", L"expanded-value") != 0, 216);
    CHECK(RegSetValueExW(types, L"Expand", 0, REG_EXPAND_SZ,
                         L"%XENORA_REG_TEST%\\tail",
                         (u32)sizeof(L"%XENORA_REG_TEST%\\tail")) == 0, 217);
    size = (u32)sizeof(out_w);
    CHECK(RegQueryValueExW(types, L"Expand", 0, &type, out_w, &size) == 0, 218);
    CHECK(type == REG_EXPAND_SZ, 219);
    CHECK(wide_equal(out_w, L"%XENORA_REG_TEST%\\tail"), 220);
    size = (u32)sizeof(out_w);
    CHECK(RegGetValueW(types, 0, L"Expand", 0, &type, out_w, &size) == 0, 221);
    CHECK(type == REG_SZ, 222);
    CHECK(wide_equal(out_w, L"expanded-value\\tail"), 223);
    CHECK(size == (u32)sizeof(L"expanded-value\\tail"), 224);
    size = (u32)sizeof(out_w);
    CHECK(RegGetValueW(types, 0, L"Expand", RRF_NOEXPAND, &type, out_w, &size) == 0,
          225);
    CHECK(wide_equal(out_w, L"%XENORA_REG_TEST%\\tail"), 226);
    // RRF_RT_REG_SZ accepts an expandable string, expands it and reports REG_SZ.
    size = (u32)sizeof(out_w);
    CHECK(RegGetValueW(types, 0, L"Expand", RRF_RT_REG_SZ, &type, out_w,
                       &size) == 0, 531);
    CHECK(type == REG_SZ && wide_equal(out_w, L"expanded-value\\tail") &&
              size == (u32)sizeof(L"expanded-value\\tail"), 532);
    // An explicit EXPAND_SZ filter requires RRF_NOEXPAND.
    size = (u32)sizeof(out_w);
    CHECK(RegGetValueW(types, 0, L"Expand", RRF_RT_REG_EXPAND_SZ, &type, out_w,
                       &size) == INVALID_PARAMETER, 533);

    // Multi-string keeps its embedded terminators and its final empty string.
    static const wide multi[] = L"alpha\0beta\0gamma\0";
    CHECK(RegSetValueExW(types, L"Multi", 0, REG_MULTI_SZ, multi,
                         (u32)sizeof(multi)) == 0, 227);
    size = (u32)sizeof(out_w);
    CHECK(RegQueryValueExW(types, L"Multi", 0, &type, out_w, &size) == 0, 228);
    CHECK(type == REG_MULTI_SZ && size == (u32)sizeof(multi), 229);
    CHECK(bytes_equal((const u8 *)out_w, (const u8 *)multi, size), 230);
    size = (u32)sizeof(out_a);
    CHECK(RegQueryValueExA(types, "MULTI", 0, &type, out_a, &size) == 0, 231);
    CHECK(type == REG_MULTI_SZ, 232);
    CHECK(size == (u32)sizeof("alpha\0beta\0gamma\0"), 233);
    CHECK(bytes_equal(out_a, (const u8 *)"alpha\0beta\0gamma\0", size), 234);

    // Binary value, read back at both widths.
    static const u8 binary[7] = {0x00, 0x01, 0x7f, 0x80, 0xfe, 0xff, 0x42};
    CHECK(RegSetValueExW(types, L"Binary", 0, REG_BINARY, binary,
                         (u32)sizeof(binary)) == 0, 235);
    size = (u32)sizeof(out_a);
    CHECK(RegQueryValueExW(types, L"BINARY", 0, &type, out_a, &size) == 0, 236);
    CHECK(type == REG_BINARY && size == (u32)sizeof(binary), 237);
    CHECK(bytes_equal(out_a, binary, size), 238);
    size = (u32)sizeof(out_a);
    CHECK(RegQueryValueExA(types, "Binary", 0, &type, out_a, &size) == 0, 239);
    CHECK(type == REG_BINARY && size == (u32)sizeof(binary), 240);
    CHECK(bytes_equal(out_a, binary, size), 241);

    // Dword and qword are stored with their exact width.
    u32 dword = 0xfeedfaceu;
    u64 qword = 0x0123456789abcdefull;
    CHECK(RegSetValueExW(types, L"Dword", 0, REG_DWORD, &dword,
                         (u32)sizeof(dword)) == 0, 242);
    size = (u32)sizeof(out_a);
    CHECK(RegQueryValueExW(types, L"DWORD", 0, &type, out_a, &size) == 0, 243);
    CHECK(type == REG_DWORD && size == 4, 244);
    CHECK(bytes_equal(out_a, (const u8 *)&dword, 4), 245);
    CHECK(RegSetValueExW(types, L"Qword", 0, REG_QWORD, &qword,
                         (u32)sizeof(qword)) == 0, 246);
    size = (u32)sizeof(out_a);
    CHECK(RegQueryValueExW(types, L"QWORD", 0, &type, out_a, &size) == 0, 247);
    CHECK(type == REG_QWORD && size == 8, 248);
    CHECK(bytes_equal(out_a, (const u8 *)&qword, 8), 249);

    // None carries no data, or opaque data, and reports its own type.
    CHECK(RegSetValueExW(types, L"None", 0, REG_NONE, 0, 0) == 0, 250);
    size = 99;
    type = 77;
    CHECK(RegQueryValueExW(types, L"NONE", 0, &type, out_a, &size) == 0, 251);
    CHECK(type == REG_NONE && size == 0, 252);
    static const u8 none3[3] = {0xaa, 0xbb, 0xcc};
    CHECK(RegSetValueExW(types, L"None3", 0, REG_NONE, none3, 3) == 0, 253);
    size = (u32)sizeof(out_a);
    CHECK(RegQueryValueExW(types, L"None3", 0, &type, out_a, &size) == 0, 254);
    CHECK(type == REG_NONE && size == 3 && bytes_equal(out_a, none3, 3), 255);

    // The unnamed default value uses a null name.
    CHECK(RegSetValueExW(types, 0, 0, REG_SZ, L"default-value",
                         (u32)sizeof(L"default-value")) == 0, 256);
    size = (u32)sizeof(out_w);
    CHECK(RegQueryValueExW(types, 0, 0, &type, out_w, &size) == 0, 257);
    CHECK(type == REG_SZ && wide_equal(out_w, L"default-value"), 258);

    // A non-ASCII string is widened exactly; the narrow form is the guest's
    // synthetic UTF-8 encoding.
    CHECK(RegSetValueExW(types, L"Accent", 0, REG_SZ, L"caf\u00e9",
                         (u32)sizeof(L"caf\u00e9")) == 0, 259);
    size = (u32)sizeof(out_w);
    CHECK(RegQueryValueExW(types, L"ACCENT", 0, &type, out_w, &size) == 0, 260);
    CHECK(type == REG_SZ && size == (u32)sizeof(L"caf\u00e9"), 261);
    CHECK(wide_equal(out_w, L"caf\u00e9"), 262);
    size = (u32)sizeof(out_a);
    CHECK(RegQueryValueExA(types, "Accent", 0, &type, out_a, &size) == 0, 263);
    CHECK(type == REG_SZ && size == 6, 264);
    CHECK(bytes_equal(out_a, (const u8 *)"caf\xc3\xa9", 6), 265);

    CHECK(RegCloseKey(reopened) == 0, 266);
    CHECK(RegCloseKey(types) == 0, 267);
}

static void check_sizes_and_get_value(void) {
    u64 types = 0;
    u64 current = 0;
    u32 type = 0;
    u32 size = 0;
    CHECK(RegOpenKeyExW(HKCU, L"Software\\XenoraRegistry\\Types", 0, KEY_READ,
                        &types) == 0, 270);
    CHECK(RegOpenKeyExW(HKLM, L"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion",
                        0, KEY_READ, &current) == 0, 271);

    // Size-only query writes the type and the exact byte count.
    type = 0;
    size = 0;
    CHECK(RegQueryValueExW(types, L"WideString", 0, &type, 0, &size) == 0, 272);
    CHECK(type == REG_SZ && size == (u32)sizeof(L"Xenora Registry Witness"), 273);

    // A short buffer reports the required size and copies nothing.
    fill(out_a, (u32)sizeof(out_a), 0xAA);
    size = (u32)sizeof(L"Xenora Registry Witness") - 1;
    CHECK(RegQueryValueExW(types, L"WideString", 0, &type, out_a, &size) ==
              MORE_DATA, 274);
    CHECK(size == (u32)sizeof(L"Xenora Registry Witness"), 275);
    CHECK(out_a[0] == 0xAA, 276);

    // RegGetValue applies the type filter and the zeroing option.
    size = (u32)sizeof(out_w);
    CHECK(RegGetValueW(types, 0, L"WideString", RRF_RT_REG_SZ, &type, out_w,
                       &size) == 0, 277);
    CHECK(wide_equal(out_w, L"Xenora Registry Witness"), 278);
    size = (u32)sizeof(out_w);
    CHECK(RegGetValueW(types, 0, L"WideString", RRF_RT_REG_DWORD, &type, out_w,
                       &size) == UNSUPPORTED_TYPE, 279);
    CHECK(size == (u32)sizeof(L"Xenora Registry Witness"), 542);
    CHECK(type == REG_SZ, 543);
    size = 0;
    CHECK(RegGetValueW(types, 0, L"WideString", RRF_RT_ANY, &type, 0, &size) == 0,
          280);
    CHECK(size == (u32)sizeof(L"Xenora Registry Witness"), 281);

    fill(out_a, 8, 0xAA);
    size = 8;
    CHECK(RegGetValueW(current, 0, L"ProductName", RRF_ZEROONFAILURE, &type, out_a,
                       &size) == MORE_DATA, 282);
    CHECK(size == (u32)sizeof(L"Xenora Synthetic Windows"), 283);
    CHECK(all_zero(out_a, 8), 284);

    u64 qword = 0;
    size = (u32)sizeof(qword);
    CHECK(RegGetValueW(types, 0, L"Qword", RRF_RT_REG_QWORD, &type, &qword,
                       &size) == 0, 285);
    CHECK(type == REG_QWORD && size == 8 && qword == 0x0123456789abcdefull, 286);
    size = (u32)sizeof(out_a);
    CHECK(RegGetValueW(types, 0, L"Dword", RRF_RT_REG_QWORD, &type, out_a,
                       &size) == UNSUPPORTED_TYPE, 287);

    // The subkey form resolves relative to the handle.
    size = (u32)sizeof(out_w);
    CHECK(RegGetValueW(HKCU, L"Software\\XenoraRegistry\\Types", L"WideString",
                       RRF_RT_REG_SZ, &type, out_w, &size) == 0, 288);
    CHECK(wide_equal(out_w, L"Xenora Registry Witness"), 289);
    size = (u32)sizeof(out_a);
    CHECK(RegGetValueA(types, 0, "WideString", RRF_RT_REG_SZ, &type, out_a,
                       &size) == 0, 290);
    CHECK(size == (u32)sizeof("Xenora Registry Witness"), 291);
    CHECK(bytes_equal(out_a, (const u8 *)"Xenora Registry Witness", size), 292);
    size = (u32)sizeof(out_a);
    CHECK(RegGetValueA(types, 0, "Expand", RRF_RT_REG_SZ, &type, out_a,
                       &size) == 0, 544);
    CHECK(type == REG_SZ && size == (u32)sizeof("expanded-value\\tail") &&
              bytes_equal(out_a, (const u8 *)"expanded-value\\tail", size), 545);
    size = (u32)sizeof(out_w);
    CHECK(RegGetValueW(HKCU, L"Software\\XenoraRegistry\\Missing", L"X", 0, &type,
                       out_w, &size) == FILE_NOT_FOUND, 293);

    CHECK(RegCloseKey(current) == 0, 294);
    CHECK(RegCloseKey(types) == 0, 295);
}

static void check_enumeration(void) {
    u64 key = 0;
    u32 disposition = 0;
    u32 dword = 0xfeedfaceu;
    u64 qword = 0x0123456789abcdefull;
    static const u8 binary[4] = {0x10, 0x20, 0x30, 0x40};
    CHECK(RegCreateKeyExW(HKCU, L"Software\\XenoraRegistry\\Enum", 0, 0, 0,
                          KEY_READ | KEY_SET_VALUE, 0, &key, &disposition) == 0,
          300);
    CHECK(RegSetValueExW(key, L"Alpha", 0, REG_SZ, L"alpha",
                         (u32)sizeof(L"alpha")) == 0, 301);
    CHECK(RegSetValueExW(key, L"Beta", 0, REG_DWORD, &dword, 4) == 0, 302);
    CHECK(RegSetValueExW(key, L"Delta", 0, REG_QWORD, &qword, 8) == 0, 303);
    CHECK(RegSetValueExW(key, L"Echo", 0, REG_BINARY, binary, 4) == 0, 304);
    CHECK(RegSetValueExW(key, L"Foxtrot", 0, REG_SZ, L"fox",
                         (u32)sizeof(L"fox")) == 0, 305);
    CHECK(RegSetValueExW(key, L"Golf", 0, REG_NONE, 0, 0) == 0, 306);

    static const wide *const names[6] = {L"ALPHA", L"BETA", L"DELTA",
                                        L"ECHO", L"FOXTROT", L"GOLF"};
    static const u32 types[6] = {REG_SZ,   REG_DWORD, REG_QWORD,
                                 REG_BINARY, REG_SZ,   REG_NONE};
    static const u32 sizes[6] = {12, 4, 8, 4, 8, 0};
    for (u32 index = 0; index < 6; index++) {
        u32 name_size = 64;
        u32 data_size = 64;
        u32 type = 0;
        fill((u8 *)enum_name, (u32)sizeof(enum_name), 0xEE);
        fill(read_a, (u32)sizeof(read_a), 0xEE);
        CHECK(RegEnumValueW(key, index, enum_name, &name_size, 0, &type, read_a,
                            &data_size) == 0, 310 + index);
        CHECK(name_size == wide_length(names[index]), 320 + index);
        CHECK(wide_equal(enum_name, names[index]), 330 + index);
        CHECK(type == types[index] && data_size == sizes[index], 340 + index);
    }
    u32 name_size = 1;
    u32 data_size = 64;
    CHECK(RegEnumValueW(key, 0, enum_name, &name_size, 0, 0, read_a, &data_size) ==
              MORE_DATA, 350);
    name_size = 64;
    data_size = 64;
    CHECK(RegEnumValueW(key, 6, enum_name, &name_size, 0, 0, read_a, &data_size) ==
              NO_MORE_ITEMS, 351);
    name_size = 64;
    data_size = 64;
    CHECK(RegEnumValueW(key, 0, enum_name, &name_size, (u32 *)1, 0, read_a,
                        &data_size) == INVALID_PARAMETER, 352);

    // The narrow enumeration carries the same canonical ASCII names.
    static const char *const narrow_names[6] = {"ALPHA", "BETA",  "DELTA",
                                               "ECHO",  "FOXTROT", "GOLF"};
    // The narrow APIs report byte counts after conversion to ANSI: "alpha"
    // and "fox" are five and three characters plus their NUL terminators.
    static const u32 narrow_sizes[6] = {6, 4, 8, 4, 4, 0};
    for (u32 index = 0; index < 6; index++) {
        u32 ansi_size = 64;
        u32 ansi_data = 64;
        u32 type = 0;
        CHECK(RegEnumValueA(key, index, enum_name_a, &ansi_size, 0, &type, read_a,
                            &ansi_data) == 0, 353 + index);
        CHECK(text_equal(enum_name_a, narrow_names[index]), 360 + index);
        CHECK(ansi_size == wide_length(names[index]), 366 + index);
        CHECK(type == types[index] && ansi_data == narrow_sizes[index],
              372 + index);
    }
    CHECK(RegCloseKey(key) == 0, 378);
}

static void check_query_info(void) {
    u64 key = 0;
    CHECK(RegOpenKeyExW(HKCU, L"Software\\XenoraRegistry\\Enum", 0,
                        KEY_READ | KEY_ENUMERATE_SUB_KEYS, &key) == 0, 380);
    u32 subkeys = 99;
    u32 max_subkey = 99;
    u32 max_class = 99;
    u32 values = 0;
    u32 max_name = 0;
    u32 max_len = 0;
    u32 security = 99;
    u32 class_size = 8;
    u64 last_write = 0x1122334455667788ull;
    fill((u8 *)out_w, 16, 0xEE);
    CHECK(RegQueryInfoKeyW(key, out_w, &class_size, 0, &subkeys, &max_subkey,
                           &max_class, &values, &max_name, &max_len, &security,
                           &last_write) == 0, 381);
    CHECK(subkeys == 0 && max_subkey == 0 && max_class == 0, 382);
    CHECK(values == 6, 383);
    CHECK(max_name == 7 && max_len == 12, 384);
    CHECK(class_size == 0 && out_w[0] == 0, 385);
    CHECK(security == 0 && last_write == 0, 386);

    // A zero-length class buffer reports the empty class without a terminator.
    class_size = 0;
    CHECK(RegQueryInfoKeyW(key, out_w, &class_size, 0, 0, 0, 0, 0, 0, 0, 0, 0) ==
              MORE_DATA, 387);
    CHECK(class_size == 0, 388);

    char class_a[8];
    fill((u8 *)class_a, (u32)sizeof(class_a), 0xEE);
    u32 ansi_class = 8;
    u32 ansi_values = 0;
    u32 ansi_max_name = 0;
    u32 ansi_max_len = 0;
    CHECK(RegQueryInfoKeyA(key, class_a, &ansi_class, 0, 0, 0, 0, &ansi_values,
                           &ansi_max_name, &ansi_max_len, 0, 0) == 0, 389);
    CHECK(ansi_class == 0 && class_a[0] == 0, 390);
    CHECK(ansi_values == 6 && ansi_max_name == 7 && ansi_max_len == 12, 391);
    CHECK(RegCloseKey(key) == 0, 392);
}

static void check_deletions(void) {
    u64 parent = 0;
    u64 delete = 0;
    u64 branch = 0;
    u64 leaf = 0;
    u64 tree = 0;
    u32 disposition = 0;
    u32 dword = 0x5a5a5a5au;
    CHECK(RegOpenKeyExW(HKCU, L"Software\\XenoraRegistry", 0,
                        KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY | DELETE,
                        &parent) == 0, 400);
    CHECK(RegCreateKeyExW(parent, L"Delete", 0, 0, 0,
                          KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY, 0,
                          &delete, &disposition) == 0, 401);
    CHECK(RegSetValueExW(delete, L"Keep", 0, REG_DWORD, &dword, 4) == 0, 402);
    CHECK(RegCreateKeyExW(delete, L"Branch", 0, 0, 0,
                          KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY, 0,
                          &branch, &disposition) == 0, 403);
    CHECK(RegCreateKeyExW(branch, L"Leaf", 0, 0, 0, KEY_READ | KEY_SET_VALUE, 0,
                          &leaf, &disposition) == 0, 404);
    CHECK(RegCloseKey(leaf) == 0, 405);

    // A key with subkeys cannot be deleted directly.
    CHECK(RegDeleteKeyW(delete, L"Branch") == ACCESS_DENIED, 406);
    CHECK(RegDeleteKeyW(delete, L"Branch\\Leaf") == 0, 407);
    CHECK(RegDeleteKeyW(delete, L"Branch\\Leaf") == FILE_NOT_FOUND, 408);
    CHECK(RegDeleteKeyW(delete, L"Branch") == 0, 409);
    CHECK(RegDeleteKeyW(delete, 0) == INVALID_PARAMETER, 410);
    CHECK(RegDeleteKeyW(0xdead, L"X") == INVALID_HANDLE, 411);

    CHECK(RegDeleteValueW(delete, L"Keep") == 0, 412);
    CHECK(RegDeleteValueW(delete, L"Keep") == FILE_NOT_FOUND, 413);
    CHECK(RegDeleteValueA(delete, "Keep") == FILE_NOT_FOUND, 414);
    CHECK(RegDeleteValueW(delete, 0) == FILE_NOT_FOUND, 415);

    // RegDeleteTree with a null subkey clears the children but keeps the key.
    CHECK(RegCreateKeyExW(parent, L"Tree", 0, 0, 0,
                          KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY | DELETE,
                          0, &tree, &disposition) == 0, 416);
    CHECK(RegSetValueExW(tree, L"RootValue", 0, REG_DWORD, &dword, 4) == 0, 417);
    u64 inner = 0;
    CHECK(RegCreateKeyExW(tree, L"One\\Two", 0, 0, 0, KEY_READ | KEY_SET_VALUE, 0,
                          &inner, &disposition) == 0, 418);
    CHECK(RegSetValueExW(inner, L"Inner", 0, REG_DWORD, &dword, 4) == 0, 419);
    CHECK(RegCloseKey(inner) == 0, 420);
    CHECK(RegDeleteTreeW(tree, 0) == 0, 421);
    u64 probe = 0;
    CHECK(RegOpenKeyExW(tree, L"One", 0, KEY_READ, &probe) == FILE_NOT_FOUND, 422);
    u32 values = 0;
    CHECK(RegQueryInfoKeyW(tree, 0, 0, 0, 0, 0, 0, &values, 0, 0, 0, 0) == 0, 423);
    CHECK(values == 0, 424);
    CHECK(RegCreateKeyExW(tree, L"One\\Two", 0, 0, 0, KEY_READ | KEY_SET_VALUE, 0,
                          &inner, &disposition) == 0, 425);
    CHECK(RegCloseKey(inner) == 0, 426);
    CHECK(RegCloseKey(tree) == 0, 427);
    CHECK(RegDeleteTreeW(parent, L"Tree") == 0, 428);
    CHECK(RegOpenKeyExW(parent, L"Tree", 0, KEY_READ, &probe) == FILE_NOT_FOUND,
          429);

    // RegDeleteKeyEx accepts one WOW64 view and rejects a nonzero reserved
    // argument or the conflicting view pair.
    u64 leaf_b = 0;
    CHECK(RegCreateKeyExW(parent, L"LeafB", 0, 0, 0, KEY_READ | KEY_SET_VALUE, 0,
                          &leaf_b, &disposition) == 0, 430);
    CHECK(RegCloseKey(leaf_b) == 0, 431);
    CHECK(RegDeleteKeyExW(parent, L"LeafB", 0x0100, 0) == 0, 432);
    CHECK(RegCreateKeyExW(parent, L"LeafC", 0, 0, 0, KEY_READ | KEY_SET_VALUE, 0,
                          &leaf_b, &disposition) == 0, 433);
    CHECK(RegCloseKey(leaf_b) == 0, 434);
    CHECK(RegDeleteKeyExW(parent, L"LeafC", 0, 1) == INVALID_PARAMETER, 435);
    CHECK(RegDeleteKeyExW(parent, L"LeafC", 0x0300, 0) == INVALID_PARAMETER, 436);
    CHECK(RegDeleteKeyExW(parent, L"LeafC", 0, 0) == 0, 437);

    // The narrow legacy delete and tree forms.
    u64 narrow_leaf = 0;
    CHECK(RegCreateKeyExA(parent, "LeafA", 0, 0, 0, KEY_READ | KEY_SET_VALUE, 0,
                          &narrow_leaf, &disposition) == 0, 438);
    CHECK(RegCloseKey(narrow_leaf) == 0, 439);
    CHECK(RegDeleteKeyA(parent, "LeafA") == 0, 440);
    u64 atree = 0;
    CHECK(RegCreateKeyExA(parent, "ATree\\Child", 0, 0, 0,
                          KEY_READ | KEY_SET_VALUE, 0, &atree, &disposition) == 0,
          441);
    CHECK(RegCloseKey(atree) == 0, 442);
    CHECK(RegDeleteTreeA(parent, "ATree") == 0, 443);
    CHECK(RegOpenKeyExW(parent, L"ATree", 0, KEY_READ, &probe) == FILE_NOT_FOUND,
          444);

    // A handle whose key was deleted reports the missing key rather than
    // panicking; the parent path still exists.
    u64 stale = 0;
    u64 gone = 0;
    CHECK(RegCreateKeyExW(parent, L"Gone", 0, 0, 0, KEY_READ | KEY_SET_VALUE, 0,
                          &gone, &disposition) == 0, 445);
    CHECK(RegOpenKeyExW(parent, L"Gone", 0, KEY_READ, &stale) == 0, 446);
    CHECK(RegDeleteKeyW(parent, L"Gone") == 0, 447);
    u32 type = 0;
    u32 size = 4;
    CHECK(RegQueryValueExW(stale, L"X", 0, &type, &dword, &size) == FILE_NOT_FOUND,
          448);
    CHECK(RegCloseKey(stale) == 0, 449);
    CHECK(RegCloseKey(gone) == 0, 450);
    CHECK(RegCloseKey(delete) == 0, 451);
    CHECK(RegCloseKey(parent) == 0, 452);
}

static void check_narrow_types(void) {
    u64 key = 0;
    u32 disposition = 0;
    u32 type = 0;
    u32 size = 0;
    u32 dword = 0x0a0b0c0du;
    u64 qword = 0xfedcba9876543210ull;
    static const u8 binary[3] = {0xde, 0xad, 0x01};
    static const u8 multi[9] = {'o', 'n', 'e', 0, 't', 'w', 'o', 0, 0};
    CHECK(RegCreateKeyExA(HKCU, "Software\\XenoraRegistry\\NarrowTypes", 0, 0,
                          0, KEY_READ | KEY_SET_VALUE, 0, &key, &disposition) ==
              0, 500);
    CHECK(RegSetValueExA(key, "None", 0, REG_NONE, 0, 0) == 0, 501);
    CHECK(RegSetValueExA(key, "Binary", 0, REG_BINARY, binary, 3) == 0, 502);
    CHECK(RegSetValueExA(key, "Dword", 0, REG_DWORD, (const u8 *)&dword, 4) == 0,
          503);
    CHECK(RegSetValueExA(key, "Qword", 0, REG_QWORD, (const u8 *)&qword, 8) == 0,
          504);
    CHECK(RegSetValueExA(key, "Multi", 0, REG_MULTI_SZ, multi, 9) == 0, 505);
    CHECK(RegSetValueExA(key, "Expand", 0, REG_EXPAND_SZ,
                         (const u8 *)"%XENORA_REG_TEST%\\tail", 23) == 0, 506);

    size = (u32)sizeof(read_a);
    CHECK(RegQueryValueExW(key, L"None", 0, &type, read_a, &size) == 0, 507);
    CHECK(type == REG_NONE && size == 0, 508);
    size = (u32)sizeof(read_a);
    CHECK(RegQueryValueExW(key, L"Binary", 0, &type, read_a, &size) == 0, 509);
    CHECK(type == REG_BINARY && size == 3 && bytes_equal(read_a, binary, 3), 510);
    size = (u32)sizeof(read_a);
    CHECK(RegQueryValueExA(key, "Binary", 0, &type, read_a, &size) == 0, 536);
    CHECK(type == REG_BINARY && size == 3 && bytes_equal(read_a, binary, 3), 537);
    size = (u32)sizeof(read_a);
    CHECK(RegQueryValueExA(key, "Dword", 0, &type, read_a, &size) == 0, 511);
    CHECK(type == REG_DWORD && size == 4 &&
              bytes_equal(read_a, (const u8 *)&dword, 4), 512);
    size = (u32)sizeof(read_a);
    CHECK(RegQueryValueExA(key, "Qword", 0, &type, read_a, &size) == 0, 513);
    CHECK(type == REG_QWORD && size == 8 &&
              bytes_equal(read_a, (const u8 *)&qword, 8), 514);
    size = (u32)sizeof(read_a);
    CHECK(RegQueryValueExA(key, "Multi", 0, &type, read_a, &size) == 0, 515);
    CHECK(type == REG_MULTI_SZ && size == 9 && bytes_equal(read_a, multi, 9), 516);
    size = (u32)sizeof(read_a);
    CHECK(RegQueryValueExW(key, L"Expand", 0, &type, read_a, &size) == 0, 517);
    CHECK(type == REG_EXPAND_SZ && size == 46 &&
              bytes_equal(read_a, (const u8 *)L"%XENORA_REG_TEST%\\tail", 46),
          518);
    size = (u32)sizeof(out_w);
    CHECK(RegQueryValueExW(key, L"Qword", 0, &type, out_w, &size) == 0, 519);
    CHECK(type == REG_QWORD && size == 8 &&
              bytes_equal((const u8 *)out_w, (const u8 *)&qword, 8), 520);
    // The two A-written values that were only read wide are also read narrow.
    size = (u32)sizeof(read_a);
    CHECK(RegQueryValueExA(key, "None", 0, &type, read_a, &size) == 0, 527);
    CHECK(type == REG_NONE && size == 0, 528);
    size = (u32)sizeof(read_a);
    CHECK(RegQueryValueExA(key, "Expand", 0, &type, read_a, &size) == 0, 529);
    CHECK(type == REG_EXPAND_SZ && size == 23 &&
              bytes_equal(read_a, (const u8 *)"%XENORA_REG_TEST%\\tail", 23),
          530);

    // Unsupported creation options and a security descriptor are refused.
    u64 invalid = 0;
    CHECK(RegCreateKeyExW(HKCU, L"Software\\XenoraRegistry\\NarrowTypes", 0,
                          0, 2, KEY_READ, 0, &invalid, 0) == 50, 521);
    CHECK(RegCreateKeyExW(HKCU, L"Software\\XenoraRegistry\\NarrowTypes", 0,
                          0, 0, KEY_READ, (void *)1, &invalid, 0) == 50, 522);

    CHECK(RegDeleteValueA(key, "Multi") == 0, 523);
    size = (u32)sizeof(read_a);
    CHECK(RegQueryValueExA(key, "Multi", 0, &type, read_a, &size) ==
              FILE_NOT_FOUND, 524);
    CHECK(RegCloseKey(key) == 0, 525);
    CHECK(RegDeleteKeyA(HKCU, "Software\\XenoraRegistry\\NarrowTypes") == 0,
          526);
}

static void check_shorthands_and_negatives(void) {
    u64 types = 0;
    u32 type = 0;
    u32 size = 0;
    u32 dword = 0x0badf00du;
    CHECK(RegOpenKeyExW(HKCU, L"Software\\XenoraRegistry\\Types", 0,
                        KEY_READ | KEY_SET_VALUE, &types) == 0, 460);

    CHECK(RegSetKeyValueW(types, 0, L"Shorthand", REG_DWORD, &dword, 4) == 0, 461);
    size = (u32)sizeof(out_a);
    CHECK(RegQueryValueExW(types, L"SHORTHAND", 0, &type, out_a, &size) == 0, 462);
    CHECK(type == REG_DWORD && size == 4 && bytes_equal(out_a, (const u8 *)&dword, 4),
          463);
    CHECK(RegSetKeyValueA(types, 0, "ShortA", REG_SZ, "short",
                          (u32)sizeof("short")) == 0, 464);
    size = (u32)sizeof(out_w);
    CHECK(RegQueryValueExW(types, L"SHORTA", 0, &type, out_w, &size) == 0, 465);
    CHECK(type == REG_SZ && wide_equal(out_w, L"short"), 466);
    CHECK(RegSetKeyValueW(types, L"Missing", L"X", REG_DWORD, &dword, 4) ==
              FILE_NOT_FOUND, 467);

    // Legacy RegOpenKeyA has three arguments and can only open existing keys.
    u64 legacy = 0;
    CHECK(RegOpenKeyA(HKCU, "Software\\XenoraRegistry", &legacy) == 0, 468);
    CHECK(legacy != 0 && legacy != HKCU, 469);
    CHECK(RegCloseKey(legacy) == 0, 470);
    CHECK(RegOpenKeyA(HKCU, "Software\\XenoraRegistry", 0) == INVALID_PARAMETER,
          471);

    // RegCreateKeyExA creates its narrow path.
    u64 narrow = 0;
    u32 disposition = 0;
    CHECK(RegCreateKeyExA(HKCU, "Software\\XenoraRegistry\\NarrowCreated", 0, 0, 0,
                          KEY_READ | KEY_SET_VALUE, 0, &narrow, &disposition) == 0,
          472);
    CHECK(disposition == 1, 473);
    CHECK(RegCloseKey(narrow) == 0, 474);
    u64 parent = 0;
    CHECK(RegOpenKeyExW(HKCU, L"Software\\XenoraRegistry", 0,
                        KEY_READ | KEY_SET_VALUE | KEY_CREATE_SUB_KEY, &parent) ==
              0, 475);
    CHECK(RegDeleteKeyA(parent, "NarrowCreated") == 0, 476);

    // Negative argument handling on the extended open and the query.
    u64 output = 0;
    CHECK(RegOpenKeyExW(HKCU, L"Software\\XenoraRegistry", 0, 0x0300, &output) ==
              INVALID_PARAMETER, 477);
    CHECK(RegOpenKeyExW(HKCU, L"Software\\XenoraRegistry", 0, KEY_READ, 0) ==
              INVALID_PARAMETER, 478);
    u32 foreign_type = 0;
    u32 foreign_size = 0;
    CHECK(RegQueryValueExW(0x1234567880000001ull, L"X", 0, &foreign_type, 0,
                           &foreign_size) == INVALID_HANDLE, 479);

    // The legacy wide open and the narrow extended delete are covered too.
    u64 legacy_w = 0;
    CHECK(RegOpenKeyW(HKCU, L"Software\\XenoraRegistry", &legacy_w) == 0, 486);
    CHECK(legacy_w != 0 && legacy_w != HKCU, 487);
    CHECK(RegCloseKey(legacy_w) == 0, 488);
    u64 leaf_e = 0;
    CHECK(RegCreateKeyExA(parent, "LeafE", 0, 0, 0, KEY_READ | KEY_SET_VALUE, 0,
                          &leaf_e, &disposition) == 0, 489);
    CHECK(RegCloseKey(leaf_e) == 0, 490);
    CHECK(RegDeleteKeyExA(parent, "LeafE", 0x0200, 0) == 0, 491);

    // Flush and close answer their status directly.
    CHECK(RegFlushKey(types) == 0, 480);
    CHECK(RegFlushKey(0xdead) == INVALID_HANDLE, 481);
    CHECK(RegCloseKey(0xdead) == INVALID_HANDLE, 482);
    CHECK(RegCloseKey(parent) == 0, 483);
    CHECK(RegCloseKey(types) == 0, 484);
    CHECK(RegCloseKey(types) == INVALID_HANDLE, 485);
}

void entry(void) {
    check_hklm_reads();
    check_hklm_readonly();
    check_current_user_round_trips();
    check_sizes_and_get_value();
    check_enumeration();
    check_query_info();
    check_deletions();
    check_narrow_types();
    check_shorthands_and_negatives();
    ExitProcess(0);
}
