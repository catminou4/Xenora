// SPDX-License-Identifier: GPL-3.0-or-later
// Original unloadable DLL witness for FreeLibraryWhenCallbackReturns.

typedef unsigned int u32;

int _fltused;

u32 dll_entry(void *module, u32 reason, void *reserved) {
    (void)module;
    (void)reason;
    (void)reserved;
    return 1;
}
