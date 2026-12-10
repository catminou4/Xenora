# Guest process sessions, named IPC and job objects

Xenora models interprocess communication (IPC) between original PE32+ guest
programs. `CreateProcessA/W` re-executes the retained root image with separate
CPU state and guest memory, carrying the command line, environment and selected
standard handles. Child workers run natively on ARM64. In the scheduled path,
workers take deterministic session turns, so the parent can yield while a
child opens a name, signals an event or drains a pipe. This does not execute a
second executable image or establish host operating-system processes. The
session scheduler admits at most 64 active processes, with a session-wide
lifetime limit of 1,024 child launches. Independent root sessions have
separate namespaces.

Scheduled `_spawnve` and `_wspawnve` with `P_NOWAIT` start the same-image
child on a managed worker and return a handle that `_cwait` can wait on.
A consumed or explicitly closed process handle fails a subsequent `_cwait`
with `EINVAL` (22). This supports launching both sides of a redirected CRT pipeline before waiting
on either process. The `P_WAIT` path and unscheduled `P_NOWAIT` calls retain
the earlier synchronous child execution path. The synthetic `_dup2` also
retains its existing successful return value, the destination descriptor.

## Kernel object names

`CreateEventA/W`, `CreateMutexA/W`, `CreateSemaphoreA/W`, `CreateFileMappingA/W`
and `CreateJobObjectA/W` share a name table with their corresponding `Open*`
services. The table admits 1,024 live names. Names are case-sensitive,
limited to 260 UTF-16 code units, and must be nonempty after removing an
optional `Local\` or `Global\` prefix. Additional backslashes and control
characters are refused. The unprefixed form aliases `Local\`; `Global\` is
separate within this synthetic session. The ANSI form uses UTF-8; the wide
form validates UTF-16. This model has no cross-session global namespace.

Handles refer to the same object state. Creation of an existing object of the
same type returns a handle and `ERROR_ALREADY_EXISTS` (183); another object
type with that name returns `ERROR_INVALID_HANDLE` (6). Opening an absent
name returns `ERROR_FILE_NOT_FOUND` (2). Waitable opens check the requested
access mask and refuse an inheritable open. Closing the last strong reference
permits the name to be reused. Supported waitable access rights govern the
corresponding synchronization operations.

Named sections share sparse page storage, so separately mapped writable and
read-only views observe the same bytes. `FILE_MAP_COPY` creates a private
page-local copy on writes. Opening checks protection and access. Re-creating
an existing named section retains its original size and requires matching
protection. Paging-file-backed sections have a 256 MiB backing-size cap and a
session backing budget of one sixteenth of detected host physical memory, up
to 1 GiB (256 MiB when unknown). Existing synthetic-file-backed mapping and
aligned-offset rules remain in effect. This backing budget and job memory
accounting are independent limits.

## Job objects

`CreateJobObjectA/W`, `OpenJobObjectA/W`, `AssignProcessToJobObject`,
`IsProcessInJob`, `TerminateJobObject`, `SetInformationJobObject` and
`QueryInformationJobObject` operate on a bounded process group. Assignment
accepts the current-process pseudo-handle or a retained child process handle;
a process has one job, and incompatible or repeated assignment is refused.
Children created by a member inherit its job. Nested jobs and arbitrary host
processes are unsupported. Access rights are checked for assignment, query,
limit changes and termination.

| Information class | Win64 size | Supported fields |
| --- | ---: | --- |
| `JobObjectBasicAccountingInformation` (1) | 48 bytes | Instruction-based synthetic user-time fields, total processes, active processes and processes terminated for limits. |
| `JobObjectBasicLimitInformation` (2) | 64 bytes | `JOB_OBJECT_LIMIT_ACTIVE_PROCESS` (0x8). |
| `JobObjectExtendedLimitInformation` (9) | 144 bytes | Active-process limit, `JOB_OBJECT_LIMIT_PROCESS_MEMORY` (0x100), `JOB_OBJECT_LIMIT_JOB_MEMORY` (0x200), `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (0x2000), memory peaks. |

Accounting time fields use retired guest instructions as synthetic ticks. They
are not measured Windows CPU time. Memory caps apply to logical committed
guest mapped bytes, including each process's mapped views. They are neither
host resident-memory measures nor Windows commit-charge accounting.
Admission includes a check of mapped guest bytes before child guest entry.
Growth is checked against current per-process and aggregate usage. The
charge is refreshed after successful growth, deallocation and at scheduler
turns. Unsupported flag bits, zero enabled limits and incompatible limits fail.
When the active-process limit is exceeded, assignment fails with
`ERROR_ACCESS_DENIED` and the excess process is marked for termination. The
accounting field `TotalTerminatedProcesses` counts terminations for job limits,
in accordance with the public accounting structure; ordinary explicit exits
or terminations do not increment that field.

`TerminateJobObject` requests the supplied exit code for active members.
Closing the last job handle with kill-on-close enabled requests exit with
Xenora's `ERROR_PROCESS_ABORTED` (1067) code. Temporary references and
membership do not count as open handles. `TerminateProcess` accepts a live
child process and publishes the termination through the guest lifecycle;
its wait and exit-code services observe completion. These actions affect
guest processes only.

## Pipes and closure

Named pipes use the local `\\.\pipe\<name>` path. The namespace admits 128
live instances, with a 1 MiB maximum queue in each direction (4 KiB when
unspecified). Message queues have a 65,536-message limit. Names are bounded to
256 UTF-16 code units and compared case-insensitively. `CreateNamedPipeA/W`
supports inbound, outbound and duplex access, byte and message types, and
blocking and nonblocking modes. Clients open the same instance through
`CreateFileA/W`. `ConnectNamedPipe`, `DisconnectNamedPipe`, `WaitNamedPipeA/W`,
`PeekNamedPipe` and `SetNamedPipeHandleState` support connection, reuse,
waiting, inspection and read-mode changes. When a client arrives before the
server calls `ConnectNamedPipe`, the server receives `ERROR_PIPE_CONNECTED`
(535). In nonblocking mode the first connect after disconnect succeeds;
later calls while awaiting a client return `ERROR_PIPE_LISTENING` (536).
Partial message reads report `ERROR_MORE_DATA` (234). `TransactNamedPipe`
combines one message write and response read without duplicating the request
across scheduler retries; `CallNamedPipeA/W` perform the documented
wait/open/transact/close sequence for message pipes, including the numeric
`NMPWAIT_NOWAIT`, default, finite and infinite availability modes. Overlapped
connect, read, write and transaction operations are represented by the bounded
pending-I/O registry described in `docs/interfaces.md`; remote pipe collection
options remain unsupported. The model uses local memory and scheduler progress,
without host sockets or remote pipe servers.

## Mailslots

Local mailslots use the `\\.\mailslot\...` namespace. Names are compared
case-insensitively, limited to 256 UTF-16 code units and may contain pseudo
directories. A live local name has one server queue, as documented for
`CreateMailslot`; duplicated server handles share that queue, while a second
independent server fails with `ERROR_ALREADY_EXISTS` (183). After final server
closure an old client remains bound to the deleted instance rather than a later
server reusing the name. Clients open the
same local name through `CreateFileA/W` using `GENERIC_WRITE`, `OPEN_EXISTING`
and `FILE_SHARE_READ`.

Client `WriteFile` calls queue complete datagrams atomically in FIFO order,
including empty datagrams. Server `ReadFile` calls consume one datagram at a
time. A short read fails with `ERROR_INSUFFICIENT_BUFFER` (122) without
consuming the datagram. `GetMailslotInfo` exposes the maximum message size,
next size, queued count and current timeout; `SetMailslotInfo` updates the
timeout. Empty reads use the scheduler for finite and infinite waits and wake
when a datagram is written; finite expiry reports `ERROR_SEM_TIMEOUT` (121)
and a zero timeout returns immediately. Detached unscheduled finite waits fail
closed as unsupported.

The implementation admits 128 live local names, 1,024 messages per slot and
1 MiB per message or queue. Remote machine, domain and `\\*` broadcast
collection are not modeled. Overlapped mailslot I/O, security descriptors and
inheritance fidelity remain unsupported. Runtime integration coverage passed
locally for narrow and wide round trips, validation failures, finite timeout
expiry and writer wakeup at cooperative scheduler quanta 1 and 64.

Anonymous and named pipe endpoint lifetime includes retained guest handle and
CRT descriptor references, including redirected child standard handles.
When the last reader closes, a writer fails with `ERROR_BROKEN_PIPE` (109);
the C runtime reports `EPIPE` (32). Final writer closure permits buffered
bytes to drain before the Win32 reader reports the closed pipe or the CRT
reader observes end-of-file. Child cleanup releases its pipe references so
waiting peers can resume. A still-open duplicate keeps its endpoint alive.

## Evidence and scope

The original witness in `fixtures/pe/multiprocess-ipc` uses the same PE image
with different parent and child arguments. The integration test runs the
production import registry under the scheduled ARM64 dynamic binary
translator and x86-64 interpreter at quanta 1 and 64. The witness passed
locally on Apple Silicon in all four configurations. It covers named-object
round trips, redirected standard handles, pipe endpoint lifetime, assignment,
explicit and last-handle job termination, child termination, and negative
handle and name cases. The separate CRT producer and consumer are spawned
before either wait and check `EPIPE` after the reader closes. The job memory
witness verifies 32 MiB caps, exact allocation refusal, peaks and successful
allocation after release. The expanded witness also exercises inheritable
`SECURITY_ATTRIBUTES` on redirected anonymous pipes, setting and querying
class 2 job limits, and `fwrite` returning `EPIPE` after the reader closes.

Verification commands for this change include:

```sh
cargo test --locked -p xenora-loader --test guest_multiprocess_ipc
cargo test --locked -p xenora-loader --test guest_createprocess --test runtime_pipes --test runtime_file_types --test guest_file_handle_states
cargo clippy --locked -p xenora-loader --all-targets -- -D warnings
```

Independent acceptance remains pending at this checkpoint. No Windows or Xbox
comparison is claimed. Game execution remains unsupported.

Public API references used for the model:

- [Kernel object namespaces](https://learn.microsoft.com/en-us/windows/win32/termserv/kernel-object-namespaces)
- [Synchronization functions](https://learn.microsoft.com/en-us/windows/win32/sync/synchronization-functions)
- [Sharing files and memory](https://learn.microsoft.com/en-us/windows/win32/memory/sharing-files-and-memory)
- [Job objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects)
- [Job object information classes](https://learn.microsoft.com/en-us/windows/win32/api/jobapi2/nf-jobapi2-setinformationjobobject)
- [`JOBOBJECT_BASIC_ACCOUNTING_INFORMATION`](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_accounting_information)
- [Named pipes](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipes)
- [Mailslots](https://learn.microsoft.com/en-us/windows/win32/ipc/mailslots)
- [`CreateMailslotW`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-createmailslotw)
- [`GetMailslotInfo`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-getmailslotinfo)
- [`SetMailslotInfo`](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setmailslotinfo)
- [`ConnectNamedPipe`](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-connectnamedpipe)
- [`TerminateProcess`](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-terminateprocess)
