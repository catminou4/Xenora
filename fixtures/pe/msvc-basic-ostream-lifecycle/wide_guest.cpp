// SPDX-License-Identifier: GPL-3.0-or-later
// Original compiled guest for the bounded Microsoft x64
// basic_ostream<wchar_t> lifecycle. Ordinary C++ constructs and destroys
// wide output streams; the compiler chooses every runtime call. Exit status 0
// means every check passed; each other status names the first failed check.
#include "ostream.hpp"

extern "C" __declspec(dllimport) const int wostream_vbtable[2] __asm(
    "??_8?$basic_ostream@_WU?$char_traits@_W@std@@@std@@7B@");

static Mirror* view(void* object) {
    return reinterpret_cast<Mirror*>(object);
}

static void check(bool condition, u32 status) {
    if (!condition) {
        ExitProcess(status);
    }
}

static void poison(void* object, u64 bytes) {
    u64* words = reinterpret_cast<u64*>(object);
    for (u64 i = 0; i < bytes / 8; ++i) {
        words[i] = 0xA5A500000000ull + i;
    }
}

static u64 locale_implementation(u64 locale) {
    return *reinterpret_cast<u64*>(locale);
}

static u32 locale_references(u64 implementation) {
    return *reinterpret_cast<u32*>(implementation + 8);
}

static void check_complete(void* object, WideStreambuf* buffer, u32 state, u32 status) {
    Mirror* fields = view(object);
    check(fields->vbtable == wostream_vbtable, status);
    check(wostream_vbtable[0] == 0 && wostream_vbtable[1] == 16 && fields->vtordisp == 0,
          status + 1);
    check(fields->vftable != nullptr && fields->vftable[0] != nullptr, status + 2);
    check(fields->standard == 0 && fields->state == state && fields->exceptions == 0 &&
              fields->flags == 0x0201 && fields->reserved_flags == 0 &&
              fields->precision == 6 && fields->width == 0 && fields->array == 0 &&
              fields->callbacks == 0 && fields->locale != 0 &&
              fields->streambuf == reinterpret_cast<u64>(buffer) && fields->tie == 0 &&
              fields->fill == 0x20,
          status + 3);
    check(heap_live(fields->locale) && locale_references(locale_implementation(fields->locale)) == 3,
          status + 4);
}

static void automatic_object() {
    alignas(8) static u8 buffer_storage[8];
    WideStreambuf* buffer = reinterpret_cast<WideStreambuf*>(buffer_storage);
    u64 locale;
    {
        std::wostream stream(buffer);
        check_complete(&stream, buffer, 0, 10);
        locale = view(&stream)->locale;
    }
    check(!heap_live(locale), 21);
}

static void heap_object_deleted_through_base() {
    std::ios_base* base = new std::wostream(nullptr);
    Mirror* fields = reinterpret_cast<Mirror*>(reinterpret_cast<u8*>(base) - 16);
    check(fields->vbtable == wostream_vbtable && fields->state == 4 && fields->streambuf == 0,
          30);
    u64 locale = fields->locale;
    u64 storage = reinterpret_cast<u64>(fields);
    delete base;
    check(!heap_live(locale), 35);
    check(!heap_live(storage), 36);
}

struct TaggedWide : std::wostream {
    u64 tag;
    explicit TaggedWide(WideStreambuf* buffer) : std::wostream(buffer), tag(0x7754) {}
};

static void derived_object() {
    alignas(8) static u8 buffer_storage[8];
    WideStreambuf* buffer = reinterpret_cast<WideStreambuf*>(buffer_storage);
    u64 locale;
    {
        TaggedWide stream(buffer);
        u8* top = reinterpret_cast<u8*>(&stream);
        u8* ios = reinterpret_cast<u8*>(static_cast<std::ios_base*>(&stream));
        check(ios - top == 24 && stream.tag == 0x7754, 40);
        Mirror* fields = reinterpret_cast<Mirror*>(ios - 16);
        const int* vbtable = *reinterpret_cast<const int* const*>(top);
        check(vbtable != wostream_vbtable && vbtable[1] == 24 && fields->vtordisp == 0,
              41);
        check(fields->state == 0 && fields->streambuf == reinterpret_cast<u64>(buffer) &&
                  fields->fill == 0x20,
              42);
        locale = fields->locale;
        check(heap_live(locale), 43);
    }
    check(!heap_live(locale), 46);
}

static void placement_object_preserves_wide_fill_padding() {
    alignas(8) static u8 buffer_storage[8];
    alignas(8) static u8 storage[sizeof(std::wostream)];
    WideStreambuf* buffer = reinterpret_cast<WideStreambuf*>(buffer_storage);
    poison(storage, sizeof(storage));
    u8 expected[6];
    for (u32 i = 0; i < 6; ++i) {
        expected[i] = storage[106 + i];
    }

    std::wostream* stream = new (storage) std::wostream(buffer);
    check(reinterpret_cast<u8*>(stream) == storage, 50);
    check_complete(stream, buffer, 0, 51);
    for (u32 i = 0; i < 6; ++i) {
        check(storage[106 + i] == expected[i], 56);
    }
    u64 locale = view(stream)->locale;
    stream->~basic_ostream();
    check(!heap_live(locale), 57);
}

extern "C" void entry() {
    automatic_object();
    heap_object_deleted_through_base();
    derived_object();
    placement_object_preserves_wide_fill_padding();
    ExitProcess(0);
}
