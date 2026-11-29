// SPDX-License-Identifier: GPL-3.0-or-later
// Original raw-ABI controls for the bounded Microsoft x64
// basic_ostream<wchar_t> lifecycle. Each mode must stop with an explicit
// refusal; reaching ExitProcess(9) means the runtime accepted invalid input.
#include "ostream.hpp"

extern "C" {
__declspec(dllimport) void* raw_construct_wide(void* object, void* buffer, u64 standard,
                                               u64 most_derived)
    __asm("??0?$basic_ostream@_WU?$char_traits@_W@std@@@std@@QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@_N@Z");
}

using Deleting = void* (*)(void* ios, u32 flags);

alignas(8) static u8 storage[sizeof(Mirror)];

extern "C" void entry() {
#if defined(XENORA_UNSUPPORTED_STANDARD)
    raw_construct_wide(storage, nullptr, 1, 1);
#elif defined(XENORA_UNSUPPORTED_ARRAY_DELETE)
    raw_construct_wide(storage, nullptr, 0, 1);
    Deleting slot = reinterpret_cast<Deleting>(reinterpret_cast<Mirror*>(storage)->vftable[0]);
    slot(storage + 16, 3);
#else
#error "select one wide control mode"
#endif
    ExitProcess(9);
}
