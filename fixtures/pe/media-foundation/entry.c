// SPDX-License-Identifier: GPL-3.0-or-later
// Freestanding Microsoft x64 ABI declarations for the calls this guest makes.
typedef long HResult;
typedef unsigned int U32;
typedef unsigned long ULong;
typedef long long Tick;

typedef struct {
    ULong data1;
    unsigned short data2;
    unsigned short data3;
    unsigned char data4[8];
} Guid;

_Static_assert(sizeof(Guid) == 16, "Windows GUID layout");

typedef struct Attributes Attributes;

// Slot positions and interface ID follow Microsoft's public mfobjects.h:
// https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/um/mfobjects.h
typedef struct {
    HResult (*query_interface)(Attributes *, const Guid *, void **);
    ULong (*add_ref)(Attributes *);
    ULong (*release)(Attributes *);
    void (*slot_3)(void);
    HResult (*get_item_type)(Attributes *, const Guid *, int *);
    void (*slots_5_to_6[2])(void);
    HResult (*get_u32)(Attributes *, const Guid *, U32 *);
    void (*slots_8_to_9[2])(void);
    HResult (*get_guid)(Attributes *, const Guid *, Guid *);
    void (*slots_11_to_18[8])(void);
    HResult (*delete_item)(Attributes *, const Guid *);
    HResult (*delete_all_items)(Attributes *);
    HResult (*set_u32)(Attributes *, const Guid *, U32);
    void (*slots_22_to_23[2])(void);
    HResult (*set_guid)(Attributes *, const Guid *, const Guid *);
    void (*slots_25_to_27[3])(void);
    HResult (*lock_store)(Attributes *);
    void (*slot_29)(void);
    HResult (*get_count)(Attributes *, U32 *);
} AttributesVtable;

struct Attributes {
    const AttributesVtable *vtable;
};

__declspec(dllimport) Tick MFGetSystemTime(void);
__declspec(dllimport) HResult MFCreateAttributes(Attributes **, U32);
__declspec(dllimport) int QueryPerformanceCounter(Tick *);
__declspec(dllimport) int QueryPerformanceFrequency(Tick *);
__declspec(dllimport) void Sleep(ULong);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(U32);

static const Guid iid_unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const Guid iid_attributes = {
    0x2cd2d921, 0xc447, 0x44a7, {0xa1, 0x3c, 0x4a, 0xda, 0xbf, 0xc2, 0x47, 0xe3},
};

static const Guid number_key = {
    0x01892088, 0x5f7b, 0x42a2, {0x9c, 0x65, 0x29, 0x47, 0x1a, 0x20, 0xf2, 0x0f},
};
static const Guid guid_key = {
    0x63e898fa, 0x67e9, 0x4399, {0xa1, 0x94, 0xbe, 0xce, 0x1f, 0x93, 0x85, 0xed},
};
static const Guid guid_value = {
    0x1bb32681, 0xc5b3, 0x44d2, {0x85, 0x5c, 0x28, 0xfe, 0x46, 0x7b, 0xa7, 0xb9},
};

static const HResult not_implemented = (HResult)0x80004001UL;
static const HResult no_interface = (HResult)0x80004002UL;
static const HResult out_of_memory = (HResult)0x8007000eUL;
static const HResult attribute_not_found = (HResult)0xc00d36e6UL;
static const HResult invalid_type = (HResult)0xc00d36bdUL;

static int guid_equals(const Guid *left, const Guid *right) {
    if (left->data1 != right->data1 || left->data2 != right->data2 ||
        left->data3 != right->data3)
        return 0;
    for (unsigned int index = 0; index < sizeof(left->data4); ++index) {
        if (left->data4[index] != right->data4[index])
            return 0;
    }
    return 1;
}

static U32 check_clock(void) {
    // The host test installs this deterministic counter in 100-nanosecond units.
    const Tick initial = 0x100001234LL;
    Tick frequency;
    Tick before;
    Tick after;
    if (!QueryPerformanceFrequency(&frequency) || frequency != 10000000)
        return 1;
    if (!QueryPerformanceCounter(&before) || before != initial || MFGetSystemTime() != before)
        return 2;
    Sleep(5);
    if (!QueryPerformanceCounter(&after) || after != initial + 50000 || MFGetSystemTime() != after)
        return 3;
    return 0;
}

static int has_count(Attributes *store, U32 expected) {
    U32 count = 0xffffffffU;
    return store->vtable->get_count(store, &count) == 0 && count == expected;
}

static U32 check_attributes(void) {
    Attributes *first = 0;
    Attributes *second = 0;
    if (MFCreateAttributes(&first, 1) != 0 || !first ||
        MFCreateAttributes(&second, 0) != 0 || !second || first == second)
        return 10;
    if (!has_count(first, 0) || !has_count(second, 0))
        return 11;

    void *unknown = 0;
    void *attributes = 0;
    if (first->vtable->query_interface(first, &iid_unknown, &unknown) != 0 || unknown != first)
        return 12;
    Attributes *identity = unknown;
    if (identity->vtable->query_interface(identity, &iid_attributes, &attributes) != 0 ||
        attributes != first)
        return 13;
    void *unsupported = first;
    if (first->vtable->query_interface(first, &guid_key, &unsupported) != no_interface || unsupported)
        return 23;
    if (first->vtable->lock_store(first) != not_implemented)
        return 24;
    Attributes *queried = attributes;
    queried->vtable->add_ref(queried);
    queried->vtable->release(queried);
    queried->vtable->release(queried);
    identity->vtable->release(identity);

    if (first->vtable->set_u32(first, &number_key, 0xfedcba98U) != 0 ||
        first->vtable->set_guid(first, &guid_key, &guid_value) != 0 ||
        second->vtable->set_u32(second, &number_key, 0x10203040U) != 0)
        return 14;
    if (!has_count(first, 2) || !has_count(second, 1))
        return 15;

    int item_type;
    if (first->vtable->get_item_type(first, &number_key, &item_type) != 0 || item_type != 19 ||
        first->vtable->get_item_type(first, &guid_key, &item_type) != 0 || item_type != 72)
        return 22;

    U32 number;
    Guid guid;
    if (first->vtable->get_u32(first, &number_key, &number) != 0 || number != 0xfedcba98U ||
        first->vtable->get_guid(first, &guid_key, &guid) != 0 || !guid_equals(&guid, &guid_value) ||
        second->vtable->get_u32(second, &number_key, &number) != 0 || number != 0x10203040U)
        return 16;
    const U32 sentinel = 0xa5a55a5aU;
    number = sentinel;
    if (first->vtable->get_u32(first, &guid_key, &number) != invalid_type || number != sentinel)
        return 17;

    if (first->vtable->delete_item(first, &number_key) != 0 ||
        first->vtable->delete_item(first, &number_key) != 0 || !has_count(first, 1))
        return 18;
    if (first->vtable->get_u32(first, &number_key, &number) != attribute_not_found ||
        number != sentinel || first->vtable->get_guid(first, &guid_key, &guid) != 0 ||
        !guid_equals(&guid, &guid_value))
        return 19;
    if (first->vtable->delete_all_items(first) != 0 || !has_count(first, 0) ||
        !has_count(second, 1))
        return 20;
    if (first->vtable->release(first) != 0 || second->vtable->release(second) != 0)
        return 21;
    return 0;
}

static U32 check_capacity(void) {
    // Bounds for the guest model are independent of Windows' backing allocator.
    enum { store_limit = 256, item_limit = 256 };
    Attributes *stores[store_limit];
    for (U32 index = 0; index < store_limit; ++index) {
        if (MFCreateAttributes(&stores[index], 0) != 0 || !stores[index])
            return 30;
    }
    Attributes *extra = stores[0];
    if (MFCreateAttributes(&extra, 0) != out_of_memory || extra || !has_count(stores[0], 0))
        return 31;
    for (U32 index = 0; index < store_limit; ++index) {
        if (stores[index]->vtable->release(stores[index]) != 0)
            return 32;
    }

    Attributes *store = 0;
    if (MFCreateAttributes(&store, 0) != 0 || !store)
        return 33;
    Guid item = number_key;
    for (U32 index = 0; index < item_limit; ++index) {
        item.data1 = index;
        if (store->vtable->set_u32(store, &item, index) != 0)
            return 34;
    }
    item.data1 = item_limit;
    if (store->vtable->set_u32(store, &item, 800) != out_of_memory ||
        !has_count(store, item_limit))
        return 35;

    item.data1 = 17;
    U32 value = 0;
    if (store->vtable->get_u32(store, &item, &value) != 0 || value != 17 ||
        store->vtable->set_u32(store, &item, 700) != 0 ||
        store->vtable->get_u32(store, &item, &value) != 0 || value != 700 ||
        !has_count(store, item_limit))
        return 36;
    if (store->vtable->delete_item(store, &item) != 0)
        return 37;
    item.data1 = item_limit;
    if (store->vtable->set_u32(store, &item, 800) != 0 ||
        store->vtable->get_u32(store, &item, &value) != 0 || value != 800 ||
        !has_count(store, item_limit))
        return 38;
    return store->vtable->release(store) == 0 ? 0 : 39;
}

void entry(void) {
    const U32 clock_result = check_clock();
    if (clock_result != 0)
        ExitProcess(clock_result);
    const U32 attributes_result = check_attributes();
    if (attributes_result != 0)
        ExitProcess(attributes_result);
    ExitProcess(check_capacity());
}
