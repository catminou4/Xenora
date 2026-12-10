// SPDX-License-Identifier: GPL-3.0-or-later
// Original freestanding witness for in-process RPC and NDR serialization.
#include "pickling.h"
#include "procedure_pickling.h"
#include "invocation.h"

__declspec(dllimport) void ExitProcess(unsigned int);

void entry(void) {
    int status = test_mes();
    if (!status) status = test_mes_procedure();
    if (!status) status = test_rpc();
    ExitProcess((unsigned int)status);
}
