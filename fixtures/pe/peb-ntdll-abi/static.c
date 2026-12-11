/* SPDX-License-Identifier: GPL-3.0-or-later */
#include "abi.h"

/* The explicitly linked DLL has no static TLS. Its successful opt-out is
   observable through the worker count and its loader-entry flags. */
static handle module;
static u32 events, disabled;
static void *load_cell;
EXPORT void SetLoadCell(void *cell) { load_cell = cell; }
EXPORT void *TakeLoadCell(void) { void *cell = load_cell; load_cell = 0; return cell; }

EXPORT handle StaticModule(void) { return module; }
EXPORT u32 StaticEvents(void) { return events; }
EXPORT u32 StaticDisabled(void) { return disabled; }
static u32 (*volatile relocated_marker)(void) = StaticEvents;
int DllMain(handle base, u32 reason, void *reserved) {
    (void)reserved;
    ++events;
    if (reason == 1) {
        module = base;
        disabled = relocated_marker == StaticEvents && DisableThreadLibraryCalls(base) != 0;
    }
    if (reason == 0 && events == 2 && disabled)
        SetEnvironmentVariableA("PEB_STATIC_DETACH", "ok");
    return 1;
}
