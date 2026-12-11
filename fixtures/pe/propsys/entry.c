// SPDX-License-Identifier: GPL-3.0-or-later
// Original guest witness for the propsys.dll surface: PROPERTYKEY text, the
// in-memory property store and its four interfaces, the serialized property
// storage, and the PROPVARIANT and VARIANT helpers. Freestanding: no CRT and
// no SDK headers. Layouts and interface identifiers are written here from the
// public propsys.h, propidl.h and wtypes.h headers and the Microsoft Learn
// pages for each function; the byte layout of the serialized storage follows
// [MS-PROPSTORE].
//
// Every expected value below is a literal worked out by hand from those
// documents. None is produced by the code under test.
//
// The process exit code is the line of the first failed check, or 0.

typedef signed char s8;
typedef short s16;
typedef int s32;
typedef long long s64;
typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;
typedef unsigned long long u64;
typedef u16 WCHAR;
typedef int HRESULT;
typedef u32 ULONG;

#define API __declspec(dllimport)
#define CHECK(x) do { if (!(x)) ExitProcess(__LINE__); } while (0)
#define HR(x) ((HRESULT)(x##u))

typedef struct { u32 Data1; u16 Data2, Data3; u8 Data4[8]; } GUID;
typedef struct { GUID fmtid; u32 pid; } PROPERTYKEY;
_Static_assert(sizeof(GUID) == 16, "GUID layout");
_Static_assert(sizeof(PROPERTYKEY) == 20, "PROPERTYKEY layout");

#define VT_EMPTY 0
#define VT_I4 3
#define VT_BSTR 8
#define VT_BOOL 11
#define VT_UI2 18
#define VT_UI4 19
#define VT_LPWSTR 31
#define VT_BLOB 65
#define VT_VECTOR 0x1000
#define VT_ARRAY 0x2000

typedef struct {
    u16 vt;
    u16 wReserved1, wReserved2, wReserved3;
    union {
        s32 lVal;
        u32 ulVal;
        s64 hVal;
        s16 boolVal;
        double dblVal;
        WCHAR *pwszVal;
        WCHAR *bstrVal;
        void *parray;
        struct { u32 cb; u8 *pBlobData; } blob;
        struct { u32 cElems; void *pElems; } ca;
        u64 raw[2];
    };
} PROPVARIANT;
_Static_assert(sizeof(PROPVARIANT) == 24, "PROPVARIANT layout");
_Static_assert(__builtin_offsetof(PROPVARIANT, ca.pElems) == 16, "vector pointer");
_Static_assert(__builtin_offsetof(PROPVARIANT, blob.pBlobData) == 16, "blob pointer");

API void __stdcall ExitProcess(u32 code);
API HRESULT __stdcall PSPropertyKeyFromString(const WCHAR *text, PROPERTYKEY *key);
API HRESULT __stdcall PSStringFromPropertyKey(const PROPERTYKEY *key, WCHAR *text, u32 units);
API HRESULT __stdcall PSCreateMemoryPropertyStore(const GUID *iid, void **store);
API HRESULT __stdcall PSGetPropertyFromPropertyStorage(const void *storage, u32 size, const PROPERTYKEY *key, PROPVARIANT *value);
API HRESULT __stdcall PropVariantCompareEx(const PROPVARIANT *left, const PROPVARIANT *right, u32 unit, u32 flags);
API HRESULT __stdcall PropVariantChangeType(PROPVARIANT *destination, const PROPVARIANT *source, u32 flags, u16 vt);
API HRESULT __stdcall PropVariantToInt32(const PROPVARIANT *value, s32 *result);
API HRESULT __stdcall PropVariantToUInt32(const PROPVARIANT *value, u32 *result);
API HRESULT __stdcall PropVariantToInt64(const PROPVARIANT *value, s64 *result);
API HRESULT __stdcall PropVariantToDouble(const PROPVARIANT *value, double *result);
API HRESULT __stdcall PropVariantToBoolean(const PROPVARIANT *value, s32 *result);
API HRESULT __stdcall PropVariantToStringAlloc(const PROPVARIANT *value, WCHAR **text);
API HRESULT __stdcall InitPropVariantFromInt32Vector(const s32 *values, u32 count, PROPVARIANT *value);
API HRESULT __stdcall InitPropVariantFromStringAsVector(const WCHAR *text, PROPVARIANT *value);
API HRESULT __stdcall VariantToPropVariant(const PROPVARIANT *variant, PROPVARIANT *value);
API HRESULT __stdcall PropVariantToVariant(const PROPVARIANT *value, PROPVARIANT *variant);
API HRESULT __stdcall PropVariantClear(PROPVARIANT *value);
API HRESULT __stdcall PropVariantCopy(PROPVARIANT *destination, const PROPVARIANT *source);
API void *__stdcall CoTaskMemAlloc(u64 size);
API void __stdcall CoTaskMemFree(void *address);
API HRESULT __stdcall SHStrDupW(const WCHAR *source, WCHAR **copy);
API WCHAR *__stdcall SysAllocString(const WCHAR *text);
API void __stdcall SysFreeString(WCHAR *text);
API u32 __stdcall SysStringLen(const WCHAR *text);
API HRESULT __stdcall VariantClear(PROPVARIANT *variant);
API u32 __stdcall SafeArrayGetDim(void *array);
API HRESULT __stdcall SafeArrayGetElement(void *array, const s32 *indices, void *value);

#define S_OKK 0
#define E_NOINTERFACE HR(0x80004002)
#define E_INVALIDARG HR(0x80070057)
#define E_NOT_SUFFICIENT_BUFFER HR(0x8007007A)
#define STG_E_INVALIDHEADER HR(0x800300FB)
#define DISP_E_OVERFLOW HR(0x8002000A)

/* Interface identifiers, from propsys.h. */
static const GUID IID_IPropertyStore = {0x886d8eeb, 0x8cf2, 0x4446, {0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99}};
static const GUID IID_IPropertyStoreCapabilities = {0xc8e2d566, 0x186e, 0x4d49, {0xbf, 0x41, 0x69, 0x09, 0xea, 0xd5, 0x6a, 0xcc}};
static const GUID IID_INamedPropertyStore = {0x71604b0f, 0x97b0, 0x4764, {0x85, 0x77, 0x2f, 0x13, 0xe9, 0x8a, 0x14, 0x22}};
static const GUID IID_IPersistSerializedPropStorage = {0xe318ad57, 0x0aa0, 0x450f, {0xac, 0xa5, 0x6f, 0xab, 0x71, 0x03, 0xd9, 0x17}};
/* IID_IStream, which a property store does not implement. */
static const GUID IID_IStream = {0x0000000c, 0x0000, 0x0000, {0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
/* The Format ID of the summary information properties, {F29F85E0-4FF9-1068-AB91-08002B27B3D9}. */
static const GUID FMTID_SUMMARY = {0xf29f85e0, 0x4ff9, 0x1068, {0xab, 0x91, 0x08, 0x00, 0x2b, 0x27, 0xb3, 0xd9}};
/* The same GUID in memory order, followed by the identifier 2: what PSPropertyKeyFromString must produce. */
static const u8 TITLE_KEY_BYTES[20] = {
    0xe0, 0x85, 0x9f, 0xf2, 0xf9, 0x4f, 0x68, 0x10, 0xab, 0x91, 0x08, 0x00, 0x2b, 0x27, 0xb3, 0xd9,
    0x02, 0x00, 0x00, 0x00,
};

typedef struct IPropertyStore IPropertyStore;
typedef struct {
    HRESULT (*QueryInterface)(void *, const GUID *, void **);
    ULONG (*AddRef)(void *);
    ULONG (*Release)(void *);
    HRESULT (*GetCount)(void *, u32 *);
    HRESULT (*GetAt)(void *, u32, PROPERTYKEY *);
    HRESULT (*GetValue)(void *, const PROPERTYKEY *, PROPVARIANT *);
    HRESULT (*SetValue)(void *, const PROPERTYKEY *, const PROPVARIANT *);
    HRESULT (*Commit)(void *);
} IPropertyStoreVtbl;
struct IPropertyStore { const IPropertyStoreVtbl *lpVtbl; };

typedef struct INamedPropertyStore INamedPropertyStore;
typedef struct {
    HRESULT (*QueryInterface)(void *, const GUID *, void **);
    ULONG (*AddRef)(void *);
    ULONG (*Release)(void *);
    HRESULT (*GetNamedValue)(void *, const WCHAR *, PROPVARIANT *);
    HRESULT (*SetNamedValue)(void *, const WCHAR *, const PROPVARIANT *);
    HRESULT (*GetNameCount)(void *, u32 *);
    HRESULT (*GetNameAt)(void *, u32, WCHAR **);
} INamedPropertyStoreVtbl;
struct INamedPropertyStore { const INamedPropertyStoreVtbl *lpVtbl; };

typedef struct IPersistSerializedPropStorage IPersistSerializedPropStorage;
typedef struct {
    HRESULT (*QueryInterface)(void *, const GUID *, void **);
    ULONG (*AddRef)(void *);
    ULONG (*Release)(void *);
    HRESULT (*SetFlags)(void *, u32);
    HRESULT (*SetPropertyStorage)(void *, const void *, u32);
    HRESULT (*GetPropertyStorage)(void *, void **, u32 *);
} IPersistSerializedPropStorageVtbl;
struct IPersistSerializedPropStorage { const IPersistSerializedPropStorageVtbl *lpVtbl; };

typedef struct IPropertyStoreCapabilities IPropertyStoreCapabilities;
typedef struct {
    HRESULT (*QueryInterface)(void *, const GUID *, void **);
    ULONG (*AddRef)(void *);
    ULONG (*Release)(void *);
    HRESULT (*IsPropertyWritable)(void *, const PROPERTYKEY *);
} IPropertyStoreCapabilitiesVtbl;
struct IPropertyStoreCapabilities { const IPropertyStoreCapabilitiesVtbl *lpVtbl; };

static int mem_eq(const void *left, const void *right, u64 count) {
    const u8 *a = left;
    const u8 *b = right;
    for (u64 index = 0; index < count; index++) {
        if (a[index] != b[index]) return 0;
    }
    return 1;
}

static int mem_zero(const void *data, u64 count) {
    const u8 *bytes = data;
    for (u64 index = 0; index < count; index++) {
        if (bytes[index] != 0) return 0;
    }
    return 1;
}

static int wcs_eq(const WCHAR *left, const WCHAR *right) {
    while (*left && *left == *right) {
        left++;
        right++;
    }
    return *left == *right;
}

static void pv_init(PROPVARIANT *value, u16 vt) {
    value->vt = vt;
    value->wReserved1 = 0;
    value->wReserved2 = 0;
    value->wReserved3 = 0;
    value->raw[0] = 0;
    value->raw[1] = 0;
}

static PROPERTYKEY summary_key(u32 pid) {
    PROPERTYKEY key;
    key.fmtid = FMTID_SUMMARY;
    key.pid = pid;
    return key;
}

static void clear(PROPVARIANT *value) {
    CHECK(PropVariantClear(value) == S_OKK);
}

/* pid 2: LPWSTR, 3: UI4, 4: BOOL, 5: VECTOR|I4, 6: BLOB. */
static void fill(IPropertyStore *store) {
    PROPVARIANT value;
    PROPERTYKEY key;
    WCHAR *text;

    key = summary_key(2);
    CHECK(SHStrDupW(L"Xenora", &text) == S_OKK);
    pv_init(&value, VT_LPWSTR);
    value.pwszVal = text;
    CHECK(store->lpVtbl->SetValue(store, &key, &value) == S_OKK);
    /* The store keeps its own copy: damaging the source changes nothing. */
    text[0] = L'Z';
    clear(&value);

    key = summary_key(3);
    pv_init(&value, VT_UI4);
    value.ulVal = 0x00C0FFEEu;
    CHECK(store->lpVtbl->SetValue(store, &key, &value) == S_OKK);

    key = summary_key(4);
    pv_init(&value, VT_BOOL);
    value.boolVal = -1;
    CHECK(store->lpVtbl->SetValue(store, &key, &value) == S_OKK);

    key = summary_key(5);
    {
        static const s32 numbers[3] = {10, -20, 30};
        CHECK(InitPropVariantFromInt32Vector(numbers, 3, &value) == S_OKK);
        CHECK(value.vt == (VT_VECTOR | VT_I4));
        CHECK(value.ca.cElems == 3);
        CHECK(store->lpVtbl->SetValue(store, &key, &value) == S_OKK);
        clear(&value);
    }

    key = summary_key(6);
    {
        u8 *bytes = CoTaskMemAlloc(5);
        CHECK(bytes != 0);
        for (u8 index = 0; index < 5; index++) bytes[index] = (u8)(index + 1);
        pv_init(&value, VT_BLOB);
        value.blob.cb = 5;
        value.blob.pBlobData = bytes;
        CHECK(store->lpVtbl->SetValue(store, &key, &value) == S_OKK);
        clear(&value);
    }
}

/* The five properties `fill` stores, read back through IPropertyStore. */
static void check_values(IPropertyStore *store) {
    PROPVARIANT value;
    PROPERTYKEY key;
    u32 count = 0;

    CHECK(store->lpVtbl->GetCount(store, &count) == S_OKK);
    CHECK(count == 5);

    key = summary_key(2);
    pv_init(&value, VT_I4);
    CHECK(store->lpVtbl->GetValue(store, &key, &value) == S_OKK);
    CHECK(value.vt == VT_LPWSTR);
    CHECK(wcs_eq(value.pwszVal, L"Xenora"));
    clear(&value);

    key = summary_key(3);
    CHECK(store->lpVtbl->GetValue(store, &key, &value) == S_OKK);
    CHECK(value.vt == VT_UI4);
    CHECK(value.ulVal == 0x00C0FFEEu);

    key = summary_key(4);
    CHECK(store->lpVtbl->GetValue(store, &key, &value) == S_OKK);
    CHECK(value.vt == VT_BOOL);
    CHECK(value.boolVal == -1);

    key = summary_key(5);
    CHECK(store->lpVtbl->GetValue(store, &key, &value) == S_OKK);
    CHECK(value.vt == (VT_VECTOR | VT_I4));
    CHECK(value.ca.cElems == 3);
    CHECK(((const s32 *)value.ca.pElems)[0] == 10);
    CHECK(((const s32 *)value.ca.pElems)[1] == -20);
    CHECK(((const s32 *)value.ca.pElems)[2] == 30);
    clear(&value);

    key = summary_key(6);
    CHECK(store->lpVtbl->GetValue(store, &key, &value) == S_OKK);
    CHECK(value.vt == VT_BLOB);
    CHECK(value.blob.cb == 5);
    for (u8 index = 0; index < 5; index++) CHECK(value.blob.pBlobData[index] == index + 1);
    clear(&value);

    /* A property the store does not hold reads as VT_EMPTY, not an error. */
    key = summary_key(99);
    pv_init(&value, VT_I4);
    CHECK(store->lpVtbl->GetValue(store, &key, &value) == S_OKK);
    CHECK(value.vt == VT_EMPTY);
}

static void check_enumeration(IPropertyStore *store) {
    u32 seen = 0;
    for (u32 index = 0; index < 5; index++) {
        PROPERTYKEY key;
        CHECK(store->lpVtbl->GetAt(store, index, &key) == S_OKK);
        CHECK(mem_eq(&key.fmtid, &FMTID_SUMMARY, 16));
        CHECK(key.pid >= 2 && key.pid <= 6);
        CHECK((seen & (1u << key.pid)) == 0);
        seen |= 1u << key.pid;
    }
    /* Pids 2 to 6, each exactly once: bits 2 to 6, 0x7C. */
    CHECK(seen == 0x7Cu);
    {
        PROPERTYKEY key;
        key.pid = 0x1234;
        CHECK(store->lpVtbl->GetAt(store, 5, &key) == E_INVALIDARG);
        CHECK(key.pid == 0);
    }
}

static void check_key_text(void) {
    PROPERTYKEY key;
    WCHAR text[64];

    CHECK(PSPropertyKeyFromString(L"{F29F85E0-4FF9-1068-AB91-08002B27B3D9} 2", &key) == S_OKK);
    CHECK(mem_eq(&key, TITLE_KEY_BYTES, 20));
    /* 38 characters of GUID, a space and one digit, plus the terminator. */
    CHECK(PSStringFromPropertyKey(&key, text, 41) == S_OKK);
    CHECK(wcs_eq(text, L"{F29F85E0-4FF9-1068-AB91-08002B27B3D9} 2"));
    CHECK(PSStringFromPropertyKey(&key, text, 40) == E_NOT_SUFFICIENT_BUFFER);

    CHECK(PSPropertyKeyFromString(L"{f29f85e0-4ff9-1068-ab91-08002b27b3d9} 4294967295", &key) == S_OKK);
    CHECK(key.pid == 0xFFFFFFFFu);
    CHECK(PSStringFromPropertyKey(&key, text, 50) == S_OKK);
    CHECK(wcs_eq(text, L"{F29F85E0-4FF9-1068-AB91-08002B27B3D9} 4294967295"));

    /* Malformed text is refused and the key is zeroed. */
    key.pid = 7;
    CHECK(PSPropertyKeyFromString(L"{F29F85E0-4FF9-1068-AB91-08002B27B3D9}2", &key) == E_INVALIDARG);
    CHECK(mem_zero(&key, 20));
    CHECK(PSPropertyKeyFromString(L"{F29F85E0-4FF9-1068-AB91-08002B27B3D9} 4294967296", &key) == E_INVALIDARG);
    CHECK(PSPropertyKeyFromString(L"{F29F85E0-4FF9-1068-AB91-08002B27B3D9} -1", &key) == E_INVALIDARG);
    CHECK(PSPropertyKeyFromString(L"F29F85E0-4FF9-1068-AB91-08002B27B3D9 2", &key) == E_INVALIDARG);
    CHECK(PSPropertyKeyFromString(L"", &key) == E_INVALIDARG);
}

static void check_named(IPropertyStore *store) {
    INamedPropertyStore *named = 0;
    PROPVARIANT value;
    WCHAR *name = 0;
    u32 count = 99;

    CHECK(store->lpVtbl->QueryInterface(store, &IID_INamedPropertyStore, (void **)&named) == S_OKK);
    CHECK(named != 0);
    CHECK(named->lpVtbl->GetNameCount(named, &count) == S_OKK);
    CHECK(count == 0);
    pv_init(&value, VT_UI4);
    value.ulVal = 7;
    CHECK(named->lpVtbl->SetNamedValue(named, L"Contoso.Tag", &value) == S_OKK);
    CHECK(named->lpVtbl->GetNameCount(named, &count) == S_OKK);
    CHECK(count == 1);
    CHECK(named->lpVtbl->GetNameAt(named, 0, &name) == S_OKK);
    CHECK(SysStringLen(name) == 11);
    CHECK(wcs_eq(name, L"Contoso.Tag"));
    SysFreeString(name);
    pv_init(&value, VT_I4);
    CHECK(named->lpVtbl->GetNamedValue(named, L"Contoso.Tag", &value) == S_OKK);
    CHECK(value.vt == VT_UI4);
    CHECK(value.ulVal == 7);
    /* The named values are a separate namespace from the keyed ones. */
    CHECK(store->lpVtbl->GetCount(store, &count) == S_OKK);
    CHECK(count == 5);
    CHECK(named->lpVtbl->Release(named) == 1);
}

static void check_named_survived(IPropertyStore *store, ULONG references_after) {
    INamedPropertyStore *named = 0;
    PROPVARIANT value;
    u32 count = 99;

    CHECK(store->lpVtbl->QueryInterface(store, &IID_INamedPropertyStore, (void **)&named) == S_OKK);
    CHECK(named->lpVtbl->GetNameCount(named, &count) == S_OKK);
    CHECK(count == 1);
    pv_init(&value, VT_I4);
    CHECK(named->lpVtbl->GetNamedValue(named, L"Contoso.Tag", &value) == S_OKK);
    CHECK(value.vt == VT_UI4);
    CHECK(value.ulVal == 7);
    CHECK(named->lpVtbl->Release(named) == references_after);
}

static void check_serialization(IPropertyStore *store) {
    IPersistSerializedPropStorage *persist = 0;
    IPropertyStore *other = 0;
    IPersistSerializedPropStorage *other_persist = 0;
    PROPVARIANT value;
    PROPERTYKEY key;
    u8 *buffer = 0;
    u32 size = 0;

    CHECK(store->lpVtbl->QueryInterface(store, &IID_IPersistSerializedPropStorage, (void **)&persist) == S_OKK);
    CHECK(persist->lpVtbl->GetPropertyStorage(persist, (void **)&buffer, &size) == S_OKK);
    CHECK(buffer != 0);
    /* The leading Store Size counts the bytes behind it; the Serialized
       Property Storage that follows begins with its own Storage Size and the
       Version "1SPS" ([MS-PROPSTORE] 2.2). Both ends are zero terminators. */
    CHECK(size > 53);
    {
        u32 store_size = (u32)buffer[0] | ((u32)buffer[1] << 8) | ((u32)buffer[2] << 16) | ((u32)buffer[3] << 24);
        CHECK(store_size == size - 4);
    }
    CHECK(buffer[8] == '1' && buffer[9] == 'S' && buffer[10] == 'P' && buffer[11] == 'S');
    CHECK(mem_zero(buffer + size - 8, 8));

    /* PSGetPropertyFromPropertyStorage reads one property without a store. */
    key = summary_key(3);
    pv_init(&value, VT_I4);
    CHECK(PSGetPropertyFromPropertyStorage(buffer, size, &key, &value) == S_OKK);
    CHECK(value.vt == VT_UI4);
    CHECK(value.ulVal == 0x00C0FFEEu);
    key = summary_key(2);
    CHECK(PSGetPropertyFromPropertyStorage(buffer, size, &key, &value) == S_OKK);
    CHECK(value.vt == VT_LPWSTR);
    CHECK(wcs_eq(value.pwszVal, L"Xenora"));
    clear(&value);
    key = summary_key(99);
    pv_init(&value, VT_I4);
    CHECK(PSGetPropertyFromPropertyStorage(buffer, size, &key, &value) == S_OKK);
    CHECK(value.vt == VT_EMPTY);

    /* A second store loads the buffer and holds the same properties. */
    CHECK(PSCreateMemoryPropertyStore(&IID_IPropertyStore, (void **)&other) == S_OKK);
    CHECK(other->lpVtbl->QueryInterface(other, &IID_IPersistSerializedPropStorage, (void **)&other_persist) == S_OKK);
    CHECK(other_persist->lpVtbl->SetPropertyStorage(other_persist, buffer, size) == S_OKK);
    check_values(other);
    check_enumeration(other);
    /* `other` holds its creation reference and the persist view's. */
    check_named_survived(other, 2);

    /* Damaged buffers are refused with a typed error and change nothing. */
    buffer[8] = '2';
    CHECK(other_persist->lpVtbl->SetPropertyStorage(other_persist, buffer, size) == STG_E_INVALIDHEADER);
    CHECK(PSGetPropertyFromPropertyStorage(buffer, size, &key, &value) == STG_E_INVALIDHEADER);
    buffer[8] = '1';
    CHECK(other_persist->lpVtbl->SetPropertyStorage(other_persist, buffer, size - 1) == STG_E_INVALIDHEADER);
    CHECK(other_persist->lpVtbl->SetPropertyStorage(other_persist, buffer, 3) == STG_E_INVALIDHEADER);
    CHECK(other_persist->lpVtbl->SetPropertyStorage(other_persist, buffer, 0) == E_INVALIDARG);
    buffer[0] ^= 0x01;
    CHECK(other_persist->lpVtbl->SetPropertyStorage(other_persist, buffer, size) == STG_E_INVALIDHEADER);
    buffer[0] ^= 0x01;
    check_values(other);
    /* And the undamaged buffer still loads. */
    CHECK(other_persist->lpVtbl->SetPropertyStorage(other_persist, buffer, size) == S_OKK);
    check_values(other);

    CoTaskMemFree(buffer);
    /* References are shared by every view. `other` has its creation reference
       and the persist view's, so the last Release returns 0. `store` has its
       creation reference and the persist view's, so releasing the view leaves 1. */
    CHECK(other_persist->lpVtbl->Release(other_persist) == 1);
    CHECK(other->lpVtbl->Release(other) == 0);
    CHECK(persist->lpVtbl->Release(persist) == 1);
}

static void check_variant_helpers(void) {
    PROPVARIANT value;
    PROPVARIANT other;
    WCHAR *text = 0;
    s32 i32 = 0x55;
    u32 u32v = 0x55;
    s64 i64 = 0x55;
    double real = 0.0;
    s32 boolean = 0x55;

    /* PropVariantTo*: coercion and overflow. */
    pv_init(&value, VT_I4);
    value.lVal = -5;
    CHECK(PropVariantToInt32(&value, &i32) == S_OKK);
    CHECK(i32 == -5);
    CHECK(PropVariantToInt64(&value, &i64) == S_OKK);
    CHECK(i64 == -5);
    CHECK(PropVariantToUInt32(&value, &u32v) == DISP_E_OVERFLOW);
    CHECK(u32v == 0);
    pv_init(&value, VT_UI4);
    value.ulVal = 3000000000u;
    CHECK(PropVariantToInt32(&value, &i32) == DISP_E_OVERFLOW);
    CHECK(i32 == 0);
    CHECK(PropVariantToUInt32(&value, &u32v) == S_OKK);
    CHECK(u32v == 3000000000u);
    CHECK(PropVariantToBoolean(&value, &boolean) == S_OKK);
    CHECK(boolean == 1);
    pv_init(&value, VT_I4);
    value.lVal = 7;
    CHECK(PropVariantToDouble(&value, &real) == S_OKK);
    /* 7.0 is 0x401C000000000000. */
    {
        union { double d; u64 bits; } view;
        view.d = real;
        CHECK(view.bits == 0x401C000000000000ull);
    }
    CHECK(PropVariantToStringAlloc(&value, &text) == S_OKK);
    CHECK(wcs_eq(text, L"7"));
    CoTaskMemFree(text);

    /* A string that reads as a number converts; text that does not is refused. */
    CHECK(SHStrDupW(L"42", &text) == S_OKK);
    pv_init(&value, VT_LPWSTR);
    value.pwszVal = text;
    CHECK(PropVariantToInt32(&value, &i32) == S_OKK);
    CHECK(i32 == 42);
    CHECK(PropVariantChangeType(&other, &value, 0, VT_I4) == S_OKK);
    CHECK(other.vt == VT_I4 && other.lVal == 42);
    clear(&value);

    /* ChangeType range checks. */
    pv_init(&value, VT_I4);
    value.lVal = 300;
    CHECK(PropVariantChangeType(&other, &value, 0, VT_UI2) == S_OKK);
    CHECK(other.vt == VT_UI2);
    value.lVal = 70000;
    CHECK(PropVariantChangeType(&other, &value, 0, VT_UI2) == DISP_E_OVERFLOW);

    /* Ordering: numbers by value, text with numeric runs by value. */
    pv_init(&value, VT_I4);
    value.lVal = 1;
    pv_init(&other, VT_I4);
    other.lVal = 2;
    CHECK(PropVariantCompareEx(&value, &other, 0, 0) == -1);
    CHECK(PropVariantCompareEx(&other, &value, 0, 0) == 1);
    CHECK(PropVariantCompareEx(&value, &value, 0, 0) == 0);
    {
        PROPVARIANT first;
        PROPVARIANT second;
        pv_init(&first, VT_LPWSTR);
        first.pwszVal = (WCHAR *)L"file2";
        pv_init(&second, VT_LPWSTR);
        second.pwszVal = (WCHAR *)L"file10";
        CHECK(PropVariantCompareEx(&first, &second, 0, 0) == -1);
        /* PVCF_USESTRCMP compares code units: '2' (0x32) sorts after '1' (0x31). */
        CHECK(PropVariantCompareEx(&first, &second, 0, 0x2) == 1);
    }

    /* A vector built from an array, copied deeply, then cleared. */
    {
        static const s32 numbers[3] = {1, 2, 3};
        CHECK(InitPropVariantFromInt32Vector(numbers, 3, &value) == S_OKK);
        CHECK(PropVariantCopy(&other, &value) == S_OKK);
        CHECK(other.vt == (VT_VECTOR | VT_I4));
        CHECK(other.ca.cElems == 3);
        CHECK(other.ca.pElems != value.ca.pElems);
        ((s32 *)value.ca.pElems)[0] = 99;
        CHECK(((const s32 *)other.ca.pElems)[0] == 1);
        CHECK(((const s32 *)other.ca.pElems)[2] == 3);
        clear(&value);
        clear(&other);
        CHECK(value.vt == VT_EMPTY);
    }

    /* A semicolon list becomes a vector of trimmed, non-empty strings. */
    CHECK(InitPropVariantFromStringAsVector(L"a; b ;;c", &value) == S_OKK);
    CHECK(value.vt == (VT_VECTOR | VT_LPWSTR));
    CHECK(value.ca.cElems == 3);
    {
        WCHAR **items = value.ca.pElems;
        CHECK(wcs_eq(items[0], L"a"));
        CHECK(wcs_eq(items[1], L"b"));
        CHECK(wcs_eq(items[2], L"c"));
    }
    CHECK(PropVariantCopy(&other, &value) == S_OKK);
    CHECK(((WCHAR **)other.ca.pElems)[1] != ((WCHAR **)value.ca.pElems)[1]);
    CHECK(wcs_eq(((WCHAR **)other.ca.pElems)[1], L"b"));
    clear(&value);
    clear(&other);
}

static void check_variant_bridge(void) {
    PROPVARIANT variant;
    PROPVARIANT value;
    WCHAR *text = 0;

    /* A VARIANT BSTR becomes a PROPVARIANT BSTR with a copy of the text. */
    pv_init(&variant, VT_BSTR);
    variant.bstrVal = SysAllocString(L"bstr");
    CHECK(variant.bstrVal != 0);
    CHECK(VariantToPropVariant(&variant, &value) == S_OKK);
    CHECK(value.vt == VT_BSTR);
    CHECK(value.bstrVal != variant.bstrVal);
    CHECK(SysStringLen(value.bstrVal) == 4);
    CHECK(wcs_eq(value.bstrVal, L"bstr"));
    clear(&value);
    CHECK(VariantClear(&variant) == S_OKK);

    /* An LPWSTR becomes a BSTR in a VARIANT. */
    CHECK(SHStrDupW(L"text", &text) == S_OKK);
    pv_init(&value, VT_LPWSTR);
    value.pwszVal = text;
    CHECK(PropVariantToVariant(&value, &variant) == S_OKK);
    CHECK(variant.vt == VT_BSTR);
    CHECK(SysStringLen(variant.bstrVal) == 4);
    CHECK(wcs_eq(variant.bstrVal, L"text"));
    CHECK(VariantClear(&variant) == S_OKK);
    clear(&value);

    /* A vector of I4 becomes a one-dimensional SAFEARRAY and comes back. */
    {
        static const s32 numbers[3] = {4, 5, 6};
        PROPVARIANT back;
        CHECK(InitPropVariantFromInt32Vector(numbers, 3, &value) == S_OKK);
        CHECK(PropVariantToVariant(&value, &variant) == S_OKK);
        CHECK(variant.vt == (VT_ARRAY | VT_I4));
        CHECK(variant.parray != 0);
        CHECK(SafeArrayGetDim(variant.parray) == 1);
        for (s32 index = 0; index < 3; index++) {
            s32 element = 0;
            CHECK(SafeArrayGetElement(variant.parray, &index, &element) == S_OKK);
            CHECK(element == index + 4);
        }
        CHECK(VariantToPropVariant(&variant, &back) == S_OKK);
        CHECK(back.vt == (VT_VECTOR | VT_I4));
        CHECK(back.ca.cElems == 3);
        CHECK(((const s32 *)back.ca.pElems)[0] == 4);
        CHECK(((const s32 *)back.ca.pElems)[1] == 5);
        CHECK(((const s32 *)back.ca.pElems)[2] == 6);
        clear(&back);
        CHECK(VariantClear(&variant) == S_OKK);
        clear(&value);
    }
}

static void check_interfaces_and_lifetime(void) {
    IPropertyStore *store = 0;
    IPropertyStoreCapabilities *capabilities = 0;
    IPersistSerializedPropStorage *persist = 0;
    void *foreign = (void *)1;
    PROPERTYKEY key;

    CHECK(PSCreateMemoryPropertyStore(&IID_IPropertyStore, (void **)&store) == S_OKK);
    CHECK(store != 0);
    {
        u32 count = 99;
        CHECK(store->lpVtbl->GetCount(store, &count) == S_OKK);
        CHECK(count == 0);
    }
    /* An interface the store does not implement is refused and the output nulled. */
    CHECK(store->lpVtbl->QueryInterface(store, &IID_IStream, &foreign) == E_NOINTERFACE);
    CHECK(foreign == 0);
    foreign = (void *)1;
    CHECK(PSCreateMemoryPropertyStore(&IID_IStream, &foreign) == E_NOINTERFACE);
    CHECK(foreign == 0);

    fill(store);
    check_values(store);
    check_enumeration(store);
    CHECK(store->lpVtbl->Commit(store) == S_OKK);
    check_named(store);
    check_serialization(store);

    CHECK(store->lpVtbl->QueryInterface(store, &IID_IPropertyStoreCapabilities, (void **)&capabilities) == S_OKK);
    key = summary_key(3);
    CHECK(capabilities->lpVtbl->IsPropertyWritable(capabilities, &key) == S_OKK);
    CHECK(store->lpVtbl->QueryInterface(store, &IID_IPersistSerializedPropStorage, (void **)&persist) == S_OKK);
    /* PERSIST_SPROPSTORE_FLAGS bit 0 is FPSPS_READONLY: writes are refused
       and IsPropertyWritable reports S_FALSE. */
    CHECK(persist->lpVtbl->SetFlags(persist, 1) == S_OKK);
    CHECK(capabilities->lpVtbl->IsPropertyWritable(capabilities, &key) == 1);
    {
        PROPVARIANT value;
        pv_init(&value, VT_UI4);
        value.ulVal = 1;
        CHECK(store->lpVtbl->SetValue(store, &key, &value) == HR(0x80030005));
    }
    CHECK(persist->lpVtbl->SetFlags(persist, 0) == S_OKK);
    check_values(store);

    /* The store holds its creation reference plus the capabilities and persist
       views taken above; the earlier named and persist views were released. */
    CHECK(persist->lpVtbl->Release(persist) == 2);
    CHECK(capabilities->lpVtbl->Release(capabilities) == 1);
    CHECK(store->lpVtbl->Release(store) == 0);
}

void entry(void) {
    check_key_text();
    check_interfaces_and_lifetime();
    check_variant_helpers();
    check_variant_bridge();
    ExitProcess(0);
}
