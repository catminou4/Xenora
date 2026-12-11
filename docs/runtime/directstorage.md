# DirectStorage-style host streaming

This document describes the bounded host middleware in `xenora-streaming`
and the guest COM adapter in `xenora-loader`. Both are original Rust
implementations informed by public Microsoft DirectStorage documentation and
the MIT-licensed public `dstorage.h`/`dstorageerr.h` headers (class B
interface evidence, CLAIM-DSTORAGE-PUBLIC-SEMANTICS). The adapter implements
the documented Windows memory-destination subset. It does not implement the
Xbox `IDStorage*X` ABI, and the console `xcrdapi.dll` import remains an
explicit refusal.

## Implemented host model

`StorageFactory` owns up to 16 queues. A queue has a file or memory source
type, a low/normal/high/realtime priority and a capacity from 1 through 256
entries. Up to 128 MiB of encoded source bytes and 128 MiB of requested output
bytes may be pending across the factory. A full queue returns an explicit
`QueueFull` refusal rather than blocking its caller.

`StorageFile` is a shared, explicitly opened regular file or an immutable
bounded byte snapshot supplied by a caller that already owns the bytes. Guest
`OpenFile` uses the snapshot form. File requests use positioned reads and
validate their complete byte range before enqueueing.
Memory requests use a shared immutable byte slice and validate offset and
length before enqueueing. Destinations are memory only: completion returns an
owned byte vector to the scheduler owner rather than writing through a guest or
arbitrary host pointer.

Requests are staged and then explicitly submitted. Request enqueueing also
performs automatic submission at half the queue capacity, following the public
DirectStorage queue description. The scheduler is caller-driven and
deterministic: `process_next` completes one already submitted command, chooses
the highest-priority ready queue, breaks same-priority ties by submission
sequence, and publishes completed requests in FIFO order inside each queue.
The public DirectStorage overview distinguishes ordered completion
notifications from the order in which work starts.

Queue markers cover:

- signal a `StreamFence` with a caller-selected value;
- set a manual- or auto-reset `StreamEvent` shared with independent waiters;
- complete one bounded status-array entry.

A status entry cannot be reused while a queued marker owns it. A failed request records the
first failure and failure count in its queue error record and signals the queue
error event. Retrieval returns and clears that record and event. The status
entry receives the first failure since the preceding status entry in the same
queue. Cancellation uses the documented `(cancellation_tag & mask) == value`
comparison for staged or not-yet-started submitted requests. Cancelled requests
are removed without failure and do not poison later markers. Closing a queue
discards all its outstanding work immediately; incomplete status entries are
not completed retroactively. The optional GPU batch path additionally accepts
a shared cancellation token. That token is checked before dispatch and again
before completion is published; it cannot recall a Metal command that already
reached the GPU.

## Guest COM adapter

`xenora-loader` binds the public `dstorage.dll` exports `DStorageGetFactory`
and `DStorageSetConfiguration`, with `dstoragecore.dll` aliases. The guest
receives original COM vtables assembled from private dispatch trampolines:

- `IDStorageFactory`: `QueryInterface`, `AddRef`, `Release`, `CreateQueue`,
  `OpenFile`, `CreateStatusArray`, `SetDebugFlags` and
  `SetStagingBufferSize`.
- `IDStorageFile`: `QueryInterface`, `AddRef`, `Release`, `Close` and
  `GetFileInformation`.
- `IDStorageQueue`/`IDStorageQueue1`: `QueryInterface`, `AddRef`, `Release`,
  `EnqueueRequest`, `EnqueueStatus`, `EnqueueSignal`, `Submit`,
  `CancelRequestsWithTag`, `Close`, `GetErrorEvent`, `RetrieveErrorRecord`,
  `Query` and `EnqueueSetEvent`.
- `IDStorageStatusArray`: `QueryInterface`, `AddRef`, `Release`, `IsComplete`
  and `GetHResult`.

The public header has no `IDStorageFactory::CreateErrorEvent`; the error event
belongs to the queue and is obtained through `IDStorageQueue::GetErrorEvent`.

`DSTORAGE_REQUEST_DESTINATION_MEMORY`, `BUFFER`, `TEXTURE_REGION` and
`MULTIPLE_SUBRESOURCES` are accepted; `TILES` requests are refused explicitly,
when it is neither null nor a live COM `ID3D12Device` returned by Xenora's
`d3d12.dll` implementation. `DSTORAGE_COMPRESSION_FORMAT_GDEFLATE` is decoded
by the clean-room tiled decoder in `xenora-streaming`; Zstandard is decoded by
the bounded RFC 8878 CPU decoder in `xenora-compress`.

The GPU destinations first recognize live COM `ID3D12Resource` objects and
write through their registered backing store. The legacy synthetic path writes
into `xenora_graphics.dll` resources. Because those legacy resources are
opaque graphics handles rather than COM objects, the `Resource` field of `DSTORAGE_DESTINATION_BUFFER`,
`DSTORAGE_DESTINATION_TEXTURE_REGION` and
`DSTORAGE_DESTINATION_MULTIPLE_SUBRESOURCES` carries the opaque
`xenora_graphics.dll` resource handle value directly in the pointer-sized
field; no fake `ID3D12Resource` COM wrapper is invented. This is a documented
Xenora contract for synthetic guests, not a claim about the Windows runtime.
An unknown, destroyed or type-incompatible handle is refused at enqueue with
`E_INVALIDARG` recorded in the error record. Buffer destinations validate
`Offset + Size` against the live buffer extent and require the destination
size to equal `uncompressed_size`. Texture-region destinations validate the
subresource index, the region bounds against the mip extent and BC1 4x4 block
alignment, and require the exact tightly-packed byte count of the region.
Multiple-subresources destinations fill the mip chain sequentially from
`FirstSubresource` and require the exact total byte count of the targeted
subresources. The writes land in the resource backing before the request
completes, so later draws observe them.

When the resource pointer is a live COM object, the registered type is
authoritative. Buffers accept byte ranges inside their extent; texture regions
and multiple subresources use the tightly packed Xenora mip/slice backing
layout documented in `dstorage-zstd.md`. `EnqueueSignal` similarly prefers a
live COM `ID3D12Fence` and advances that exact object, waking completions
registered by `SetEventOnCompletion`, before falling back to an opaque legacy
graphics fence. Released and foreign pointers never fall through to the legacy
handle interpretation.

The public Windows enum has no ZLIB or LZ4 built-in. Xenora maps zlib, raw LZ4
block and LZ4 frame to application-defined custom-format slots
(`DSTORAGE_CUSTOM_COMPRESSION_0 + 1`, `+ 2`, `+ 3`) so the existing bounded
decoders can be exercised by synthetic witnesses. Those slots are a Xenora
test extension, not a claim that the Windows runtime accepts them or that an
application-defined decompression queue exists here.

`OpenFile` reads a wide path through the same guest path grammar as the
synthetic Win32 file services, resolves it against the synthetic `C:` drive,
and copies the file into an immutable, bounded in-memory snapshot. No host
path is opened and a traversal path is clamped to the virtual drive root.
`GetFileInformation` reports the real virtual-file size in
`BY_HANDLE_FILE_INFORMATION`, with one link, a fixed synthetic volume serial
and the deterministic guest clock's timestamps.

Completion is synchronous and deterministic at `Submit`: queued requests are
decoded by `StorageFactory::process_next`, the exact decoded bytes are written
into the guest destination buffer, status entries receive the first failure
since the preceding status entry, guest event handles are set in enqueue order,
and `DSTORAGE_ERROR_RECORD` receives the first failure and its count. A full
queue is refused instead of blocking the guest, and that bounded refusal is
reported through the error record. The guest mirror counts pending requests,
status markers and event markers against the queue capacity, so a guest cannot
grow marker state without bound. `Close` stops further work and completes
pending guest status entries with `E_DSTORAGE_QUEUE_CLOSED`; the host
middleware's own `close_queue` keeps its separate rule that internal status
entries are not completed retroactively. `EnqueueSignal(fence, value)` validates the opaque `xenora_graphics.dll`
fence handle at enqueue (an invalid or null fence records `E_INVALIDARG` with
the signal command type), orders the signal FIFO behind the preceding
requests in the guest mirror, and signals the `GraphicsContext` fence when
those requests complete at `Submit`, so `XenoraGetFenceCompletedValue` and
`XenoraWaitForFence` observe it immediately. Cancellation retains signal
markers because they carry no request state. Released COM objects remain as bounded
guest-memory tombstones so a later method call is rejected deterministically
instead of reaching freed host state.
discards its outstanding queued work. Closing that queue or dropping its
factory releases unpublished status reservations. A discarded slot stays
incomplete and can be reserved by a later marker.

## Asynchronous host storage

Create an opt-in host factory with `StorageFactory::new_async(worker_count)`
for 1 through 4 native workers. A submission can start positioned reads and
decoding immediately. The owner calls `poll_next` to retrieve a completed
buffer or publish a status, fence, or event without waiting for worker I/O.
The opt-in factory's `process_next` performs the same nonblocking poll.

A single queue can use multiple workers for consecutive submitted requests
until the next status, fence, or event marker. Priority and submission order
select among eligible queues. The owner publishes only the earliest remaining
request in each queue. A marker waits for all preceding flights to retire,
and ready work from independent queues can still publish.

Queue capacity and factory byte charges include dispatched jobs. Cancellation
and close discard their pending results and release their charges when the
owner polls and reaps them. Factory destruction joins outstanding workers.
A blocked host file read can delay destruction.

The pending byte budgets count declared request sizes. Asynchronous worker
admission also reserves actual decoder output capacity. Each LZ4 frame or
GDeflate job reserves its decoder's full 64 MiB output limit even if the
request declares fewer bytes. The staging limit applies to the requested
output size. The workers share a 128 MiB output-buffer budget plus one extra
overflow byte per worker for DEFLATE. Codec scratch is separately
bounded by the decoder. Workers return owned buffers to the host scheduler.

## Phoenix guest CPU batches

The experimental guest DirectStorage service defaults to inline CPU file and
memory transfer. An inline drain reuses one input buffer and releases it on
return. Compressed requests can also allocate a decoded buffer. Input and
output are each capped at 16 MiB per transfer.

Short reads and invalid zlib streams leave the destination unchanged. A
failure in one submit remains pending until the next status marker, whose
result covers the transfers since the previous marker. The next marker
starts a new interval. The tests exercise these boundaries with synthetic
requests on the loader service.

Set `XENORA_DS_FILE_WORKERS` to an integer from 1 to 4 to use file workers
with `XENORA_DSTORAGE_FACTORY_X=1`. The loader starts one pool per factory at
the first file queue. Each worker accepts one pinned positioned read or zlib
job at a time, with up to 16 MiB of input and 16 MiB of decoded output per
worker. Each active worker slot reuses one input buffer across batches
in the current drain. An exact plain read uses those bytes directly.
A zlib job still returns a separate decoded buffer. The drain releases
reusable input buffers when it returns. Entering 0 selects the default
inline path. An invalid value fails file queue creation. Memory-source
queues always use the guest executor.

The executor dispatches groups of file jobs and publishes results in queue
order, before each following status or event marker. Workers have no
guest-memory access. Guest `Submit` waits for the batch. Cancellation
removes staged copies, and closing a queue discards its unsubmitted work. Reads from the same
backing share its lock. With `XENORA_DS_REQUEST_TRACE`, the drain reports the
observed worker job and batch counts, fully read and decoded bytes, read and
decode time summed across workers, and total elapsed drain time.
`worker_input_growths` counts successful increases in input-buffer capacity.
A growth can count even if a later read, decode, or guest write fails.
The ordinary PE regression reads from an admitted native file and checks
two capacity increases across four requests on two workers. An earlier
successful write survives a later short read to the same destination.

### Guest queue inspection

The experimental guest table exposes `QueueQuery` and `QueueQuery1` at
its existing slots 11 and 13. Both return the admitted source type, capacity,
priority and original guest name pointer. The extended record also returns
the queue's auto-submit option. The name pointer remains a guest value and
the query never reads its target. The returned empty-slot count reserves one
slot as described by the public query contract. The experimental queue's
existing admission still permits entries up to its configured capacity.
For automatic queues, `RequestCountUntilAutoSubmit` counts toward the
queue's existing rounded-up half-capacity trigger. Xenora reports zero in
that field for queues with automatic submission disabled.

The ordinary authored PE verifies both record sizes and their surrounding
bytes, checks the counts after cancellation and submission, and exercises
automatic and manual queues. The slot assignments describe Xenora's
experimental table. The record layouts are derived from public declarations
and standard Win64 alignment. [Queue info](https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/system/dstorage/structs/dstorage_queue_info) · [Extended queue info](https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/system/dstorage/structs/dstorage_queue_info1)

### Guest Win32 event markers

The experimental queue's `QueueSetEvent` entry (slot 12 in Xenora's table)
accepts a live Win32 event handle with modify access. The queue retains the
event object until the marker retires. Closing or recycling the original
handle cannot redirect the signal. The executor publishes earlier copies
and status entries before signaling the event and waking guest waiters.
An event marker leaves the first failure available to the following status
entry. Auto-reset events are consumed by a successful wait. Manual-reset
events stay signaled until reset. Closing the queue discards unsubmitted
event markers without signaling them.

The original PE fixtures exercise `xenora run`. The memory fixture checks
zero-time waits before submission, exact payload bytes, failed zlib input,
both event reset modes, and queue closure. The file fixture runs two workers
on plain and compressed reads from a synthetic guest file. It releases the
file object and removes the path before submission, then checks the exact
bytes, status, event, and worker trace. The existing factory and queue
identity policy remains experimental. The public contract for event markers
is described in [Microsoft's EnqueueSetEvent reference](https://learn.microsoft.com/en-us/gaming/gdk/docs/reference/system/dstorage/interfaces/idstoragequeuex1/methods/idstoragequeuex_enqueuesetevent).

```sh
cargo test --locked -p xenora --test guest_dstorage_events
cargo test --locked -p xenora-loader --lib services::dstorage_identity::
cargo test --locked -p xenora-streaming --test dstorage
```

## Compression slice

Each request is independently decodable. The host model currently supports:

- uncompressed bytes with exact source/destination size equality;
- RFC 1950 zlib and RFC 1951 raw DEFLATE through the existing bounded decoder;
- raw LZ4 blocks through the existing bounded decoder;
- one complete LZ4 frame through the new safe-Rust frame decoder;
- public tiled GDeflate (`DSTORAGE_COMPRESSION_FORMAT_GDEFLATE`) through the
  existing clean-room decoder, validated byte-exactly against independently
  generated vectors.
- one complete LZ4 frame through the safe-Rust frame decoder;
- a tiled GDeflate stream through Xenora's existing scalar CPU decoder.

The LZ4 frame decoder validates the public frame magic, descriptor version,
reserved bits, block-size code, optional content size, header checksum,
independent or linked block history, uncompressed blocks, block checksums and
content checksum. It rejects dictionaries, concatenated frames, skippable
frames, trailing bytes, malformed blocks and truncation. Input is capped at
128 MiB and output at 64 MiB. Compressed file offsets must be 16-byte aligned,
matching the public console-facing compressed-input rule. LZ4 frame support is
a Xenora host middleware addition, not a claim that it is a built-in Xbox
DirectStorage compression format.

Zstandard GPU decoding, LZ4-frame GPU decoding, GPU-private
(not guest-backed) buffer or texture destinations, the `TILES` destination,
custom decompression callbacks, background
latency hiding and recall of dispatched Metal commands are not implemented in
this slice.

## GPU batch execution

With the `metal-codecs` feature, `StorageFactory::process_next_gpu_batch` keeps
the same caller-driven priority scheduler but completes a bounded batch instead
of one request. It selects the highest-priority ready queue, takes consecutive
request entries from that queue front, and stops before the first marker,
unsupported codec or per-chunk overflow. FIFO marker behavior is therefore
unchanged. A caller can still use `process_next` for CPU execution or for a
queue whose front entry is not GPU-compatible.

The GPU path validates before reading sources or allocating batch memory. One
batch contains at most 64 requests, 16 MiB of aggregate encoded payload and
16 MiB of aggregate decoded payload; each request additionally retains the
existing per-chunk Metal codec bounds. Validated file or memory bytes are copied
into a page-aligned zero-copy shared input allocation. One Metal compute
invocation decodes one independent request into a disjoint word-aligned range
of one zero-copy shared output allocation. Stored bytes, RFC 1950 zlib, RFC
1951 raw DEFLATE and raw LZ4 blocks are supported. LZ4 frames remain CPU-only
because the Metal kernel is a block codec, not a frame parser.

Successful results are byte ranges owned by the caller in the batch output
allocation. A malformed stream fails only its own request, records the normal
queue error information and has its disjoint output range zeroed before the
allocation is exposed. Unknown GPU status words or native Metal execution
failure are batch errors and leave the source queue unchanged.

The dispatch is synchronous at this host boundary. `GpuBatchCancellation` is a
logical in-flight cancellation mechanism: another thread can set the shared
token while the owner is blocked in the synchronous call, and completion is
then suppressed even though the bounded GPU work runs to completion. This is
not command recall, preemption, background worker scheduling or latency hiding.
For `Compression::GDeflate`, a valid stream must decode to the exact
requested byte count. A valid stream with a different decoded size produces
`StorageFailure::SizeMismatch`. A malformed stream carries the decoder's
error through `StorageFailure::GDeflate`. The path works in both inline
and asynchronous host factories. The tests decode a memory request inline
and an aligned file range asynchronously, comparing every returned byte with
the original vector's plaintext.
[Public format description](https://github.com/microsoft/DirectStorage/blob/main/GDeflate/GDeflate/README.md)

Zstandard, GPU destinations, custom decompression callbacks, descriptor
arrays, and hardware decoding remain outside this host queue's contract.
Guest DirectStorage has its own decoder and request formats.

## Bounds and evidence

The important host bounds are:

- 16 queues per factory;
- 256 entries per queue;
- 128 MiB pending encoded input and 128 MiB pending output per factory;
- 64 MiB maximum requested output and configurable staging-buffer bound;
- 1,024 entries per status array;
- 256 bytes of request diagnostic name;
- 64 requests, 16 MiB encoded input and 16 MiB decoded output per GPU batch.

The focused host tests cover priority ordering, FIFO order, half-capacity
automatic submission, explicit submission, cancellation masks, status reuse,
error-record reset, independent event waiters, atomic validation failures,
aligned compressed file reads, unaligned plain file reads, zlib, raw DEFLATE
primitives already covered by archive tests, raw LZ4, LZ4 frames, multi-megabyte
memory copies, staging limits and output byte budgets. The guest COM witness is
an original freestanding PE32+ image that runs the same scenarios on both the
ARM64 DBT and the x86-64 interpreter: factory and queue creation, memory and
file sources, uncompressed/zlib/LZ4 transfers, status and event completion,
cancellation, corrupt-stream and full-queue errors, queue close, error records,
file information, path confinement and a released-object call. Rebuild the
checked-in image with `sh fixtures/pe/build-dstorage-com.sh`; `--check` proves
that the source still reproduces the committed bytes. Native Metal batch tests cover
multi-megabyte mixed-codec bit equality, comparison with independently computed
CPU queue output, priority selection, malformed-stream isolation, cancellation,
atomic aggregate-input backpressure and FIFO marker boundaries. A focused churn suite also performs
10,000 queue create/close cycles and 10,000 submit/process memory-request
cycles, then verifies that no queue entry, pending source byte or pending output
byte remains. LZ4 frame hardening checks every strict truncation prefix and one
systematic byte mutation at every byte position of the independent reference
frame, requiring that any mutation which still parses decodes exactly the same
plaintext. A deterministic 1,024-case malformed corpus mutates, truncates,
inserts into and extends a small valid frame while exercising the bounded
decoder without panics. Zlib request validation checks every strict truncation
prefix and one systematic byte mutation at every byte position of an
independently framed stored stream; any accepted mutation must decode exactly
the same plaintext. Raw DEFLATE strict prefixes, damaged LEN/NLEN structure and
trailing bytes are rejected without inventing checksum protection that the
format does not provide. A focused churn suite also performs 10,000 alternating
zlib, raw DEFLATE, raw LZ4-block and LZ4-frame compressed request cycles with
no pending byte budget left behind. Independent LZ4 frame vectors were produced
by the reference `lz4` command-line program, while their plaintext is recreated
arithmetically in the tests. Local execution evidence is recorded in
CLAIM-DSTORAGE-HOST-M1.

Remaining unsupported contracts are authentic Xbox `IDStorage*X` interface
layout, GPU-private (non guest-backed) destinations, the `TILES` destination,
GPU decoding of LZ4 frames/GDeflate/Zstandard, application-defined custom decompression queues,
background worker scheduling, recall of dispatched GPU commands, real title
assets, and any claim of compatibility with commercial software or console
hardware. The guest COM path is local DBT and interpreter evidence only;
independent acceptance remains pending.
The host factory has a Rust API. Guest work uses a separate experimental
service with synchronous submission. Authentic Xbox interface layout, GPU
destinations, real title assets, and commercial or console compatibility
remain unverified or unsupported.
