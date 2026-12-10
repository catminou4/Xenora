// SPDX-License-Identifier: GPL-3.0-or-later
//
// Auxiliary image for the PSAPI/Toolhelp32 witness: a real DLL the program
// loads so the module enumerations must describe two images.

typedef unsigned int u32;

int DllMain(void *module, u32 reason, void *reserved) {
    (void)module;
    (void)reason;
    (void)reserved;
    return 1;
}

__declspec(dllexport) u32 XenoraTpAuxValue(void) { return 7; }
