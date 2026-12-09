# Guest exceptions, guard pages and dynamic stack memory

This page records the current Windows-shaped exception and virtual-memory
runtime contract for original PE32+ fixtures. It is a desktop Win64 model built
from public documentation and original witnesses. It is not evidence of Xbox
kernel behavior, console compatibility or commercial game execution.

## Per-page virtual-memory state

Guest reservations track committed pages at 4 KiB granularity inside each
64 KiB-aligned reservation. `VirtualProtect`, partial `MEM_COMMIT` and partial
`MEM_DECOMMIT` can split one reservation into separate `VirtualQuery` regions.
The query result exposes the allocation base, allocation protection, region
base/size, state, current protection and private type of the queried run.
Cross-reservation spans and malformed protect/free requests are refused.

The modeled protection set is `PAGE_NOACCESS`, `PAGE_READONLY`,
`PAGE_READWRITE`, `PAGE_WRITECOPY`, `PAGE_EXECUTE`, `PAGE_EXECUTE_READ`,
`PAGE_EXECUTE_READWRITE`, `PAGE_EXECUTE_WRITECOPY` and the `PAGE_GUARD`
modifier. Copy-on-write pages become private read/write or execute/read/write
pages on the first guest write. Execution
permission changes bump the translation mutation epoch so stale translated
code is not reused. Service-memory failures remain service ABI errors; only a
fault caused by guest instruction execution enters guest exception dispatch.

## Guarded dynamic stacks

The root thread, worker threads and fibers reserve their requested stack size
but commit only the configured initial portion at the high end. One committed
`PAGE_READWRITE | PAGE_GUARD` page sits immediately below the committed range,
with lower pages left reserved and an ultimate non-convertible floor page at
the bottom. The public TEB fields `StackBase` (`+0x08`) and `StackLimit`
(`+0x10`) describe the active high end and committed low boundary; fiber
switches update the active stack identity.

A guest access to the moving stack guard is handled transparently when lower
reserved memory remains: the touched guard becomes writable, the next lower
page is committed as the new guard, `TEB.StackLimit` moves down and the
faulting instruction is retried. Growth is deliberately one page at a time so
compiler stack probes and ordinary synchronous frame writes follow the same
contract. Committed growth is not decommitted merely because frames return.

At the final convertible guard, the guard is consumed and the dispatcher raises
`STATUS_STACK_OVERFLOW`. `SetThreadStackGuarantee` records the active stack's
overflow-handling guarantee. A zero or smaller request follows the documented
query/ignore behavior; a larger request is page-rounded when used. At overflow,
the guarantee pages between the floor and the final guard are committed so the
exception dispatcher and handler have usable stack space. `_resetstkoflw`
re-arms the consumed guard after the guest has recovered to a high stack
pointer. The fiber association follows the active fiber stack rather than a
host worker identity.

A `PAGE_GUARD` outside a dynamic stack is one-shot: the guard bit is consumed
and the access raises `STATUS_GUARD_PAGE_VIOLATION` with the documented access
kind and faulting address.

## Fault-to-exception mapping

A precise guest instruction fault produces an x64 `EXCEPTION_RECORD` and a
1232-byte x64 `CONTEXT` aligned to 16 bytes. The context captures control,
integer, flags, MXCSR, x87 state and `Xmm0`-`Xmm15`. `RtlCaptureContext`
captures its service caller rather than the import trampoline. The interpreter
faults before committing the faulting instruction. The DBT checked-memory and
instruction boundaries restore the architectural faulting RIP and completed
instruction count before dispatch rather than reporting stale block-entry
state; TF-limited translations remain distinct from full blocks.

The current mappings are:

| Guest cause | Status |
| --- | --- |
| unmapped, inaccessible or protection-violating data access | `STATUS_ACCESS_VIOLATION`, access kind 0/1 and faulting address |
| instruction fetch or execute-protection fault | `STATUS_ACCESS_VIOLATION`, access kind 8 and faulting address |
| non-stack one-shot guard access | `STATUS_GUARD_PAGE_VIOLATION` |
| final dynamic-stack guard access | `STATUS_STACK_OVERFLOW` |
| zero divisor | `STATUS_INTEGER_DIVIDE_BY_ZERO` |
| nonzero-divisor quotient overflow | `STATUS_INTEGER_OVERFLOW` |
| `int3` | `STATUS_BREAKPOINT`, with RIP at the `0xCC` byte |
| illegal instruction/`ud2` | `STATUS_ILLEGAL_INSTRUCTION` |
| completed instruction while TF is set | `STATUS_SINGLE_STEP` |

The `int3` continuation contract is the Windows x64 one: a handler that
returns `EXCEPTION_CONTINUE_EXECUTION` must advance `CONTEXT.Rip` itself when
it wants to skip the breakpoint byte. TF is sampled so an instruction that
merely sets TF does not trap before its successor completes. Hardware single
stepping, host debuggers and host signal delivery remain outside this guest
model.

## Dispatch order and continuation

`RaiseException`, CPU faults and fail-fast construction share bounded guest
memory records and depth limits. Dispatch follows the modeled order:

1. vectored exception handlers in registration order, with first-registration
   handlers before last-registration handlers;
2. stack-based x64 SEH through static `.pdata`, registered dynamic tables and
   the existing `__C_specific_handler`/MSVC exception machinery;
3. vectored continue handlers when continuation was selected;
4. the process unhandled-exception filter, invoked as guest code;
5. process termination with the exception code when no path handles or
   continues the exception.

A handler selecting `EXCEPTION_CONTINUE_EXECUTION` has its modified context
copied back into the live CPU before continue handlers run. Nested exceptions
are depth-bounded and fail closed rather than recursing indefinitely.
`RaiseFailFastException` remains terminal rather than a debugger contract.

## Dynamic unwind tables and context restore

`RtlLookupFunctionEntry` searches static image function tables, direct dynamic
tables, growable tables and callback tables. `RtlInstallFunctionTableCallback`
validates the public low-bit identifier rule and invokes the registered guest
callback during lookup. Returned entries must cover the requested control PC.
Registration is capacity-bounded and overlapping ranges are refused; deletion
prunes active unwind walks consistently.

`RtlRestoreContext` restores ordinary context records and owns the CPU
continuation. `STATUS_LONGJUMP` records merge the documented nonvolatile jump-buffer
state into the context before restore. Records carrying
`STATUS_UNWIND_CONSOLIDATE` currently fail closed with `InvalidUnwind`; the
consolidated-unwind callback protocol is an explicit partial boundary, not
silently guessed. The unwind paths used by Xenora's
own `RtlUnwindEx` and structured-exception machinery do not depend on the
unmodeled service records.

## Witnesses and verification

The original Clang/LLD PE32+ witnesses are reproducible with:

```sh
fixtures/pe/stack-guard-growth/build.sh --check
fixtures/pe/veh-hw-faults/build.sh --check
fixtures/pe/dynamic-jit-eh/build.sh --check
```

Focused execution coverage is:

```sh
cargo test --locked -p xenora-loader --test guest_stack_guard_growth
cargo test --locked -p xenora-loader --test guest_veh_hw_faults
cargo test --locked -p xenora-loader --test guest_dynamic_jit_eh
cargo test --locked -p xenora-loader --test guest_veh_pageguard
cargo test --locked -p xenora-loader --test runtime_dynamic_tables
```

The witnesses cover guarded recursive growth, overflow recovery through the
guarantee and `_resetstkoflw`, non-stack guard delivery, repaired
`PAGE_NOACCESS` continuation, divide-by-zero register/RIP modification,
`int3` continuation, copy-on-write privacy, dynamic direct/callback unwind
tables, interpreter and DBT scheduler quanta, DBT linking modes and two
parallel workers. They include a 96 KiB-frame `__chkstk` probe in the stack witness across
`-O0`, `-O1` and `-O2`; they do not claim consolidated-unwind `RtlRestoreContext` semantics.
