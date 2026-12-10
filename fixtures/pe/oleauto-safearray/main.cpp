// SPDX-License-Identifier: GPL-3.0-or-later
//
// Original freestanding PE32+ x86-64 witness for the oleaut32.dll SAFEARRAY
// and VT_ARRAY ownership surface. It declares the Win64 SAFEARRAY,
// SAFEARRAYBOUND and VARIANT layouts itself, so running it also proves the
// guest-visible descriptor layout: cDims at 0x00, fFeatures at 0x02,
// cbElements at 0x04, cLocks at 0x08, four alignment bytes, pvData at 0x10 and
// rgsabound at 0x18, with 24 + 8 * cDims bytes in total.
//
// Public ABI references:
// - https://learn.microsoft.com/en-us/windows/win32/api/oaidl/ns-oaidl-safearray
// - https://learn.microsoft.com/en-us/windows/win32/api/oaidl/ns-oaidl-safearraybound
// - https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearraycreate
// - https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearrayredim
// - https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearraygetelement
// - https://learn.microsoft.com/en-us/windows/win32/api/oleauto/nf-oleauto-safearrayptrofindex
//
// Dimension order: Microsoft documents rgsabound[0] as the left-most dimension
// and rgsabound[cDims - 1] as the right-most, while SafeArrayGetElement and
// SafeArrayPtrOfIndex take rgIndices[0] as the right-most dimension. This
// witness therefore passes {right, left} and expects the linear cell
// (left - lower_left) * 3 + (right - lower_right) in a 3 by 3 array.
//
// Every failed check exits with its own non-zero status, so the loader test
// names the exact assertion that disagreed.

using u8 = unsigned char;
using u16 = unsigned short;
using u32 = unsigned int;
using i32 = int;
using BString = wchar_t*;
static_assert(sizeof(wchar_t) == 2);

struct SafeArrayBound {
    u32 elements;
    i32 lower;
};
static_assert(sizeof(SafeArrayBound) == 8);

struct SafeArray {
    u16 dimensions;
    u16 features;
    u32 element_size;
    u32 locks;
    void* data;
    SafeArrayBound bounds[1];
};
static_assert(sizeof(SafeArray) == 32);
static_assert(__builtin_offsetof(SafeArray, features) == 2);
static_assert(__builtin_offsetof(SafeArray, element_size) == 4);
static_assert(__builtin_offsetof(SafeArray, locks) == 8);
static_assert(__builtin_offsetof(SafeArray, data) == 16);
static_assert(__builtin_offsetof(SafeArray, bounds) == 24);

struct Variant {
    u16 type;
    u16 reserved1;
    u16 reserved2;
    u16 reserved3;
    union {
        i32 integer;
        u16 boolean;
        double real;
        BString string;
        void* pointer;
        unsigned long long bits;
        void* pointers[2];
    } value;
};
static_assert(sizeof(Variant) == 24);
static_assert(__builtin_offsetof(Variant, value) == 8);

constexpr u16 vt_empty = 0;
constexpr u16 vt_i4 = 3;
constexpr u16 vt_r8 = 5;
constexpr u16 vt_bstr = 8;
constexpr u16 vt_variant = 12;
constexpr u16 vt_record = 0x24;
constexpr u16 vt_unknown = 0x0d;
constexpr u16 vt_array = 0x2000;
constexpr u16 fadf_havevartype = 0x0080;
constexpr u16 fadf_bstr = 0x0100;
constexpr u16 fadf_variant = 0x0800;
constexpr i32 ok = 0;
constexpr i32 invalid_argument = static_cast<i32>(0x80070057u);
constexpr i32 pointer = static_cast<i32>(0x80004003u);
constexpr i32 unexpected = static_cast<i32>(0x8000ffffu);
constexpr i32 bad_index = static_cast<i32>(0x8002000bu);
constexpr i32 array_locked = static_cast<i32>(0x8002000du);

extern "C" {
__declspec(dllimport) __declspec(noreturn) void ExitProcess(u32);
__declspec(dllimport) BString SysAllocString(const wchar_t*);
__declspec(dllimport) void SysFreeString(BString);
__declspec(dllimport) u32 SysStringLen(BString);
__declspec(dllimport) void VariantInit(Variant*);
__declspec(dllimport) i32 VariantClear(Variant*);
__declspec(dllimport) i32 VariantCopy(Variant*, const Variant*);
__declspec(dllimport) SafeArray* SafeArrayCreate(u16, u32, const SafeArrayBound*);
__declspec(dllimport) SafeArray* SafeArrayCreateVector(u16, i32, u32);
__declspec(dllimport) i32 SafeArrayDestroy(SafeArray*);
__declspec(dllimport) u32 SafeArrayGetDim(SafeArray*);
__declspec(dllimport) u32 SafeArrayGetElemsize(SafeArray*);
__declspec(dllimport) i32 SafeArrayGetVartype(SafeArray*, u16*);
__declspec(dllimport) i32 SafeArrayGetLBound(SafeArray*, u32, i32*);
__declspec(dllimport) i32 SafeArrayGetUBound(SafeArray*, u32, i32*);
__declspec(dllimport) i32 SafeArrayPtrOfIndex(SafeArray*, const i32*, void**);
__declspec(dllimport) i32 SafeArrayGetElement(SafeArray*, const i32*, void*);
__declspec(dllimport) i32 SafeArrayPutElement(SafeArray*, const i32*, const void*);
__declspec(dllimport) i32 SafeArrayAccessData(SafeArray*, void**);
__declspec(dllimport) i32 SafeArrayUnaccessData(SafeArray*);
__declspec(dllimport) i32 SafeArrayCopy(SafeArray*, SafeArray**);
__declspec(dllimport) i32 SafeArrayCopyData(SafeArray*, SafeArray*);
__declspec(dllimport) i32 SafeArrayRedim(SafeArray*, SafeArrayBound*);
}

#define CHECK(code, condition) do { if (!(condition)) ExitProcess(code); } while (0)

namespace {

bool equals(BString text, const wchar_t* expected) {
    if (text == nullptr) return expected == nullptr;
    u32 length = SysStringLen(text);
    for (u32 index = 0; index <= length; ++index) {
        wchar_t want = expected[index];
        if (text[index] != want) return false;
        if (want == 0) return true;
    }
    return expected[length] == 0;
}

// Two-dimensional VT_I4 storage with a negative left-most bound and a
// non-zero right-most bound, so index order cannot be confused with offset.
void two_dimensional_layout() {
    const SafeArrayBound bounds[2] = {{3, -2}, {3, 10}};
    SafeArray* array = SafeArrayCreate(vt_i4, 2, bounds);
    CHECK(1, array != nullptr);
    CHECK(2, array->dimensions == 2);
    CHECK(3, array->features == fadf_havevartype);
    CHECK(4, array->element_size == 4);
    CHECK(5, array->locks == 0);
    CHECK(6, array->data != nullptr);
    CHECK(7, array->bounds[0].elements == 3 && array->bounds[0].lower == -2);
    CHECK(8, array->bounds[1].elements == 3 && array->bounds[1].lower == 10);
    // 24 bytes of header plus eight bytes per dimension.
    CHECK(9, reinterpret_cast<u8*>(array->bounds + 2) ==
                 reinterpret_cast<u8*>(array) + 40);

    CHECK(10, SafeArrayGetDim(array) == 2);
    CHECK(11, SafeArrayGetElemsize(array) == 4);
    u16 vartype = 0;
    CHECK(12, SafeArrayGetVartype(array, &vartype) == ok && vartype == vt_i4);
    i32 bound = 0;
    CHECK(13, SafeArrayGetLBound(array, 1, &bound) == ok && bound == -2);
    CHECK(14, SafeArrayGetLBound(array, 2, &bound) == ok && bound == 10);
    CHECK(15, SafeArrayGetUBound(array, 1, &bound) == ok && bound == 0);
    CHECK(16, SafeArrayGetUBound(array, 2, &bound) == ok && bound == 12);
    CHECK(17, SafeArrayGetLBound(array, 0, &bound) == bad_index);
    CHECK(18, SafeArrayGetLBound(array, 3, &bound) == bad_index);
    CHECK(19, SafeArrayGetUBound(array, 0, &bound) == bad_index);
    CHECK(20, SafeArrayGetUBound(array, 3, &bound) == bad_index);

    for (i32 left = -2; left <= 0; ++left) {
        for (i32 right = 10; right <= 12; ++right) {
            const i32 index[2] = {right, left};
            const i32 value = (left + 2) * 100 + (right - 10);
            CHECK(21, SafeArrayPutElement(array, index, &value) == ok);
            i32 read = -1;
            CHECK(22, SafeArrayGetElement(array, index, &read) == ok && read == value);
        }
    }

    void* data = nullptr;
    CHECK(23, SafeArrayAccessData(array, &data) == ok && data == array->data);
    CHECK(24, array->locks == 1);
    const i32* cells = static_cast<const i32*>(data);
    for (i32 left = -2; left <= 0; ++left) {
        for (i32 right = 10; right <= 12; ++right) {
            const i32 ordinal = (left + 2) * 3 + (right - 10);
            CHECK(25, cells[ordinal] == (left + 2) * 100 + (right - 10));
        }
    }
    CHECK(26, SafeArrayUnaccessData(array) == ok && array->locks == 0);

    void* cell = nullptr;
    const i32 inside[2] = {12, -2};
    CHECK(27, SafeArrayPtrOfIndex(array, inside, &cell) == ok);
    CHECK(28, cell == static_cast<void*>(const_cast<i32*>(cells) + 2));
    const i32 outside_right[2] = {13, -2};
    CHECK(29, SafeArrayPtrOfIndex(array, outside_right, &cell) == bad_index);
    const i32 outside_left[2] = {12, 1};
    CHECK(30, SafeArrayPtrOfIndex(array, outside_left, &cell) == bad_index);
    CHECK(31, SafeArrayPtrOfIndex(array, outside_left, nullptr) == pointer);

    const i32 bad[2] = {10, 1};
    i32 value = 5;
    CHECK(32, SafeArrayPutElement(array, bad, &value) == bad_index);
    CHECK(33, SafeArrayGetElement(array, bad, &value) == bad_index);
    CHECK(34, SafeArrayGetElement(array, inside, nullptr) == pointer);

    // Locks block the documented resize and destroy operations.
    CHECK(35, SafeArrayAccessData(array, &data) == ok);
    const SafeArrayBound resized[1] = {{2, 0}};
    CHECK(36, SafeArrayRedim(array, const_cast<SafeArrayBound*>(resized)) == array_locked);
    CHECK(37, SafeArrayDestroy(array) == array_locked);
    CHECK(38, SafeArrayUnaccessData(array) == ok);
    CHECK(39, SafeArrayUnaccessData(array) == unexpected);
    CHECK(40, SafeArrayDestroy(array) == ok);
    CHECK(41, SafeArrayDestroy(array) == invalid_argument);
    CHECK(42, SafeArrayDestroy(nullptr) == ok);
    CHECK(43, SafeArrayGetDim(nullptr) == 0);
    CHECK(44, SafeArrayGetElemsize(nullptr) == 0);
    CHECK(45, SafeArrayAccessData(nullptr, &data) == invalid_argument);
}

void creation_refusals() {
    const SafeArrayBound bounds[1] = {{2, 0}};
    CHECK(50, SafeArrayCreate(vt_i4, 0, bounds) == nullptr);
    CHECK(51, SafeArrayCreate(vt_i4, 17, bounds) == nullptr);
    CHECK(52, SafeArrayCreate(vt_i4, 1, nullptr) == nullptr);
    CHECK(53, SafeArrayCreate(vt_record, 1, bounds) == nullptr);
    CHECK(54, SafeArrayCreate(vt_unknown, 1, bounds) == nullptr);
    const SafeArrayBound empty[1] = {{0, 0}};
    CHECK(55, SafeArrayCreate(vt_i4, 1, empty) == nullptr);
    const SafeArrayBound huge[1] = {{0xffffffffu, 0}};
    CHECK(56, SafeArrayCreate(vt_i4, 1, huge) == nullptr);
    CHECK(57, SafeArrayCreateVector(vt_i4, 0, 0) == nullptr);

    // Sixteen dimensions of 65535 elements exceed the documented 16 MiB bound.
    SafeArrayBound wide[16];
    for (u32 index = 0; index < 16; ++index) wide[index] = {65535, 0};
    CHECK(58, SafeArrayCreate(0x10 /*VT_I1*/, 16, wide) == nullptr);
}

// One-dimensional BSTR vector: ownership, resize, copy and VARIANT wrapping.
void owned_string_vector() {
    SafeArray* array = SafeArrayCreateVector(vt_bstr, 0, 3);
    CHECK(60, array != nullptr);
    CHECK(61, array->dimensions == 1);
    CHECK(62, array->element_size == 8);
    CHECK(63, (array->features & fadf_havevartype) != 0);
    CHECK(64, (array->features & fadf_bstr) != 0);
    CHECK(65, SafeArrayGetDim(array) == 1);

    BString alpha = SysAllocString(L"alpha");
    CHECK(66, alpha != nullptr && SysStringLen(alpha) == 5);
    const i32 one = 1;
    CHECK(67, SafeArrayPutElement(array, &one, alpha) == ok);
    // The caller keeps its own string; the array stores a duplicate.
    CHECK(68, SysStringLen(alpha) == 5);

    BString read = nullptr;
    CHECK(69, SafeArrayGetElement(array, &one, &read) == ok);
    CHECK(70, read != nullptr && read != alpha);
    CHECK(71, equals(read, L"alpha"));
    SysFreeString(read);
    read = nullptr;

    // Replacing a cell releases the string it used to own.
    BString beta = SysAllocString(L"be");
    CHECK(72, beta != nullptr);
    CHECK(73, SafeArrayPutElement(array, &one, beta) == ok);
    CHECK(74, SafeArrayGetElement(array, &one, &read) == ok && equals(read, L"be"));
    SysFreeString(read);
    read = nullptr;

    SafeArrayBound grow = {6, 0};
    CHECK(75, SafeArrayRedim(array, &grow) == ok);
    i32 bound = 0;
    CHECK(76, SafeArrayGetUBound(array, 1, &bound) == ok && bound == 5);
    CHECK(77, SafeArrayGetElement(array, &one, &read) == ok && equals(read, L"be"));
    SysFreeString(read);
    read = nullptr;

    SafeArrayBound shrink = {2, 0};
    CHECK(78, SafeArrayRedim(array, &shrink) == ok);
    CHECK(79, SafeArrayGetUBound(array, 1, &bound) == ok && bound == 1);
    CHECK(80, SafeArrayGetElement(array, &one, &read) == ok && equals(read, L"be"));
    SysFreeString(read);
    read = nullptr;
    const i32 outside = 2;
    CHECK(81, SafeArrayGetElement(array, &outside, &read) == bad_index);

    SafeArray* copy = nullptr;
    CHECK(82, SafeArrayCopy(array, &copy) == ok && copy != nullptr && copy != array);
    CHECK(83, SafeArrayGetDim(copy) == 1 && copy->element_size == 8);
    CHECK(84, SafeArrayGetElement(copy, &one, &read) == ok && equals(read, L"be"));
    CHECK(85, read != beta);
    SysFreeString(read);
    read = nullptr;

    // A VT_ARRAY|VT_BSTR variant owns the descriptor VariantClear releases.
    Variant original = {};
    Variant duplicate = {};
    original.type = static_cast<u16>(vt_array | vt_bstr);
    original.value.pointer = array;
    CHECK(86, VariantCopy(&duplicate, &original) == ok);
    CHECK(87, duplicate.type == static_cast<u16>(vt_array | vt_bstr));
    CHECK(88, duplicate.value.pointer != nullptr && duplicate.value.pointer != array);
    SafeArray* duplicated = static_cast<SafeArray*>(duplicate.value.pointer);
    CHECK(89, SafeArrayGetDim(duplicated) == 1);
    CHECK(90, SafeArrayGetElement(duplicated, &one, &read) == ok && equals(read, L"be"));
    SysFreeString(read);
    read = nullptr;

    CHECK(91, VariantClear(&original) == ok);
    CHECK(92, original.type == vt_empty && original.value.pointer == nullptr);
    CHECK(93, SafeArrayGetDim(array) == 0);
    CHECK(94, SafeArrayGetDim(duplicated) == 1);
    CHECK(95, VariantClear(&duplicate) == ok);
    CHECK(96, SafeArrayGetDim(duplicated) == 0);

    // The caller's string and the SafeArrayCopy are independent of the array.
    SysFreeString(beta);
    CHECK(97, SafeArrayGetElement(copy, &one, &read) == ok && equals(read, L"be"));
    SysFreeString(read);
    read = nullptr;

    SafeArray* target = SafeArrayCreateVector(vt_bstr, 0, 2);
    CHECK(98, target != nullptr);
    CHECK(99, SafeArrayCopyData(copy, target) == ok);
    CHECK(100, SafeArrayGetElement(target, &one, &read) == ok && equals(read, L"be"));
    SysFreeString(read);
    read = nullptr;
    SafeArray* mismatched = SafeArrayCreateVector(vt_bstr, 0, 3);
    CHECK(101, mismatched != nullptr);
    CHECK(102, SafeArrayCopyData(copy, mismatched) == invalid_argument);
    CHECK(103, SafeArrayDestroy(mismatched) == ok);
    CHECK(104, SafeArrayDestroy(target) == ok);
    CHECK(105, SafeArrayDestroy(copy) == ok);
}

// A VT_VARIANT vector storing an integer, a double and a nested BSTR.
void variant_vector() {
    SafeArray* array = SafeArrayCreateVector(vt_variant, 0, 3);
    CHECK(110, array != nullptr);
    CHECK(111, array->element_size == 24);
    CHECK(112, (array->features & fadf_variant) != 0);
    CHECK(113, (array->features & fadf_havevartype) != 0);

    Variant integer = {};
    integer.type = vt_i4;
    integer.value.integer = 1234;
    // 2.5 as an IEEE-754 binary64 pattern, so the guest needs no C runtime
    // floating-point helper and the copy is checked bit for bit.
    Variant real = {};
    real.type = vt_r8;
    real.value.bits = 0x4004000000000000ull;
    Variant text = {};
    text.type = vt_bstr;
    text.value.string = SysAllocString(L"nested");
    CHECK(114, text.value.string != nullptr);

    const i32 zero = 0;
    const i32 one = 1;
    const i32 two = 2;
    CHECK(115, SafeArrayPutElement(array, &zero, &integer) == ok);
    CHECK(116, SafeArrayPutElement(array, &one, &real) == ok);
    CHECK(117, SafeArrayPutElement(array, &two, &text) == ok);

    Variant out = {};
    CHECK(118, SafeArrayGetElement(array, &zero, &out) == ok && out.type == vt_i4);
    CHECK(119, out.value.integer == 1234);
    VariantInit(&out);
    CHECK(120, SafeArrayGetElement(array, &one, &out) == ok && out.type == vt_r8);
    CHECK(121, out.value.bits == 0x4004000000000000ull);
    VariantInit(&out);
    CHECK(122, SafeArrayGetElement(array, &two, &out) == ok && out.type == vt_bstr);
    CHECK(123, equals(out.value.string, L"nested"));
    CHECK(124, out.value.string != text.value.string);
    CHECK(125, VariantClear(&out) == ok && out.type == vt_empty);

    Variant wrapper = {};
    wrapper.type = static_cast<u16>(vt_array | vt_variant);
    wrapper.value.pointer = array;
    CHECK(126, VariantClear(&wrapper) == ok);
    CHECK(127, SafeArrayGetDim(array) == 0);
    SysFreeString(text.value.string);
}

}  // namespace

extern "C" void entry() {
    two_dimensional_layout();
    creation_refusals();
    owned_string_vector();
    variant_vector();
    ExitProcess(0);
}
