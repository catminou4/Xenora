# Engineering progress

Xenora is an experimental research project. Verified work is restricted to
independently authored synthetic programs and shaders; commercial game
execution and authentic Xbox startup are unsupported. Progress is measured by
reproducible tests, not by estimated game compatibility percentages.

## Reading the progress graphic

- **Decoded forms** counts rows marked decoded in the [status registry](status.toml), out of all rows in that reviewed gfx1030 instruction inventory.
- **Accepted Metal forms** counts rows with accepted native fixture readback, over the same inventory. See the [form-by-form results](shaders/instruction-coverage.md) and [implementation checkpoint](testing/phase-02-baseline.md#implementation-checkpoint) for class A evidence from Apple M5.

## Feature status

<!-- status:features:start -->
| Feature | Target | Implementation | Correctness | Hardware | Evidence | Limits |
| --- | --- | --- | --- | --- | --- | --- |
| native-compute | arm64 macOS | implemented | initial-native-suite-passed | verified on Apple M5 | A | Trusted MSL with bounded word buffers and an original native offscreen rendering test on Apple M5. |
| synthetic-gfx1030 | gfx1030 Wave32 | three-fixture-demo-implemented | three-way-output-passed | verified on Apple M5 | A, B | Synthetic memory contract, statically resolved forward control flow, exact positive normal FP32 only. |
| guest-compute-dispatch | gfx1030 Wave32, ARM64 macOS, synthetic PE32+ x86-64 guest | implemented | synthetic-guest-parity-passed | verified on Apple M1 Max | A | 32–256 threads in multiples of 32, 256 groups, 65,536 threads per dispatch, 256 KiB per buffer and one uniform CBV-driven countdown. Synthetic integer subset. Tested on one Apple M1 Max with Metal validation, maintainer acceptance pending. Game execution unsupported. Xbox ABI and other GPUs unverified. |
| guest-graphics-path | arm64 macOS | implemented | guest-frame-readback-passed | verified on Apple M4 and Apple M1 Max | A | One instance per textured or indexed draw (a flat non-indexed draw of any positive instance count draws the image of one instance; zero instances draw nothing), a float4 position per vertex at the bound stride plus an optional float4 texture coordinate for a textured draw, R8G8B8A8 render targets and textures of at most 512 by 512 pixels, a point sampler with clamp addressing, and synchronous draw execution and readback. Flat, textured and indexed draws are triangle lists. The legacy translated-RDNA2 path supports one root b0 constant buffer and indexed multi-triangle draws with D32 depth test/write; the original 512 by 512 scene has exact reference and Metal validation on M1 Max. See translated-graphics-attachments for extended attachment, scissor and stencil support on M1 Max. Upload/readback heaps and render target views remain outside this ABI. |
| translated-graphics-attachments | arm64 macOS and synthetic gfx1030 | implemented | guest-attachment-readback-passed | verified on Apple M1 Max | A | Bounded indexed triangle lists and translated synthetic shaders. The original 4 by 3 PE fixture has exact color, depth and stencil readback through both CPU execution engines on the software reference and native Metal on Apple M1 Max. One sampled RGBA8 texture with point-clamp sampler; synthetic guest pipeline and resource ABI. Independent acceptance, Xbox and game execution remain unverified. |
| guest-dxgi-swapchain | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | synthetic-six-image-witness-passed | verified on Apple M1 Max | A | Two or three buffers, at most 512 by 512 pixels, logical RGBA8 surface aliases for RGBA8 and BGRA8 declarations, synthetic display/timing and waitable credits, bounded explicit capture history. Exact six-frame CPU and native Metal readback passed locally, with Metal API and shader validation. Independent acceptance pending. Game execution, Windows and Xbox comparison remain unsupported. |
| guest-frame-pipeline | arm64 macOS | implemented | guest-scene-readback-passed | verified on Apple M1 Max | A | A synthetic ABI, not Direct3D 12, with three authored programs instead of translated console shaders; triangle lists, one colour target, a bounded stencil subset, D24S8 depth kept as float, targets up to 1920 by 1080, textures up to 2048 by 2048, 128 MiB per context and eight pending submissions. No game or Xbox execution. |
| guest-raytracing | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | synthetic-guest-parity-passed | verified on Apple M1 Max | A | 64 BLAS, 16 TLAS, 64 MiB live structure budget, 1,024 instances, 65,536 rays per batch, synchronous operations. Local unambiguous-scene evidence on one Apple M1 Max with Metal API/shader validation, maintainer acceptance pending. Game execution unsupported. DXR and Xbox compatibility unverified. |
| guest-cpp-path | arm64 macOS | implemented | guest-cpp-program-passed | not-applicable | A | The hosted program uses the Itanium C++ ABI guard services for thread-safe function-local statics. That program itself is built with -fno-exceptions and -fno-rtti; Microsoft FH4 exception witnesses are covered separately and remain bounded. One worker thread, one guest at a time under the deterministic cooperative scheduler, and a bounded command-line and file environment. |
| guest-dbghelp | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable | A | Current synthetic process and calling thread only; export tables, no PDB/DWARF or external symbol sources; flat AMD64 stack addresses, no custom unwind callbacks; up to 256 KiB captured stack and 1 MiB dump, only a writable synthetic C: file handle. Windows/Xbox comparison and commercial game execution unsupported; independent maintainer acceptance pending. |
| guest-audio-path | arm64 macOS | implemented | native-guest-audio-suite-passed | verified on Apple M1 Max | A | Bounded Windows audio interfaces and codecs. Voice and send filters, a built-in volume meter and reverb, and WASAPI event-driven buffering, stream clock, render loopback and synthetic capture are covered by local CPU tests only, outside the native claims of this row, and were not compared with Windows or Xbox audio. No XAPOs implemented by a guest, host microphone capture, exclusive mode, XMA decoding, physical waveform measurement or Xbox execution. Independent acceptance remains pending. |
| host-streaming | arm64 macOS | implemented | native-gpu-batch-suite-passed | verified on Apple M1 Max | A | Host middleware. The separate guest-dstorage-com row covers the memory-destination COM adapter; this row does not claim an authentic Xbox ABI, GPU-private or texture destination, LZ4-frame/GDeflate GPU decoding, recall of dispatched GPU work or commercial-title evidence. Independent acceptance remains pending. |
| guest-dstorage-com | arm64 macOS | implemented | local-dbt-interpreter-and-metal-witness-passed | not-applicable |  | Public Windows DirectStorage layouts and identifiers only; memory and xenora_graphics.dll buffer/texture-region/multiple-subresources destinations through opaque graphics handles; source types memory and synthetic-VFS file; uncompressed, public GDeflate, zlib and raw LZ4 block plus LZ4 frame through Xenora custom-format slots; no TILES destination, Zstandard, GPU-private destinations, authentic Xbox IDStorage*X ABI, asynchronous worker scheduling, real title assets or commercial-title compatibility. xcrdapi.dll!DStorageGetFactory is an explicit E_NOTIMPL stub. Independent acceptance remains pending. |
| host-media-av | arm64 macOS | implemented | native-hardware-av-sync-passed | verified on Apple M1 Max | A | Host-only original MOV/MP4/M4V and WAV fixtures. One H.264 video track, one frame per compressed sample, no independent pixel-value comparison, compressed audio, AAC, embedded MOV audio, seek, network input, Media Foundation ABI, guest registration, renderer integration, real-time guarantee, protected content, Windows or Xbox behavior. Independent acceptance remains pending. |
| xbox-execution | Xbox Series X\|S | unsupported | untested | unverified | U | Game execution, proprietary guest containers and full guest execution-mask divergence are unsupported. The console launch ABI is unknown. |
<!-- status:features:end -->

## Guest USER32 windows and messages

The deterministic USER32 model now covers Unicode classes and windows, the
`WM_NCCREATE`/`WM_CREATE` `CREATESTRUCT` handoff, `GWLP_USERDATA` and
`GWLP_WNDPROC`, bounded `cbWndExtra`, synthetic geometry and monitor queries,
same-thread `SendMessage`, a blocking `GetMessage` loop with `PostQuitMessage`,
and clock-driven `SetTimer`/`KillTimer` records including `TIMERPROC`
dispatch. It remains a headless synthetic model with no host surface,
painting, input, z-order or menu, and it has not been compared with Windows
or Xbox. An original PE witness passes locally on Apple Silicon through both
the ARM64 DBT and the x86-64 interpreter; independent acceptance is pending.
See [USER32 windows, messages and timers](runtime/thread-messages.md).

## Guest DXGI swapchain presentation

The partial guest DXGI COM interfaces connect synthetic USER32 windows to
Xenora graphics queues. Swapchains own two or three render-target resources,
track surface references, support bounded resize and kernel-backed latency
credits, and capture explicitly presented images. The native path uses
`MetalPresenter` headless rings and checked texture readback. The six-image
synthetic witness passed locally on the software reference and on native
Metal on Apple M1 Max with API and shader validation. See the
[guest DXGI contract](runtime/dxgi-swapchain.md) for the implemented subset and
its synthetic adapter, timing and resource policies. Independent static
review covered the corrected documented subset; formal maintainer acceptance
and independent runtime reruns are pending. Windows comparison and Xbox hardware are unverified; game execution
remains unsupported.

## Reproduce

Run on native Apple Silicon with Rust 1.100.0, Xcode 27.2, Python 3.11 or later and LLVM 23.1.6. The verified host was Apple M5 with macOS 27.3. Metal's safe and precise compile options must be available. Use up to four Cargo jobs total across at most two builds, one GPU workload and one fuzz or mutation campaign at a time. The final checkpoint used two Cargo jobs.

```sh
export CARGO_BUILD_JOBS=2
scripts/bootstrap.sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace
scripts/assemble-fixture.sh --check
LLVM_BIN="$(brew --prefix llvm)/bin" cargo test --locked -p xenora-decoder --test gfx1030 -- --include-ignored --nocapture
scripts/test-gpu.sh
scripts/demo.sh
scripts/audit/native.sh
scripts/audit/claims.sh
scripts/audit/dependencies.sh
```

The independent CPU validation tests are part of the workspace. The native suite and optional LLVM oracle run separately so CPU-only CI can report them accurately. Final local logs are under ignored `artifacts/`. Keep the historical lab and candidate logs separate.


## Win32 fibers and fiber-local storage

The guest runtime now implements a bounded Win32 fiber subset: thread
conversion, explicit fiber creation, cooperative context switches, deletion,
per-fiber FLS ownership and FLS destructor dispatch. Fiber switches preserve
Win64 nonvolatile integer state, conditionally preserve XMM6-XMM15/MXCSR/x87
state under `FIBER_FLAG_FLOAT_SWITCH`, and update the public `NT_TIB` stack
and fiber-data fields used by stack-limit queries, the fiber macros and SEH.
An original freestanding PE32+ witness exercises a three-fiber ring, deep
recursion, register and floating-point preservation, fiber FLS isolation and
destructors, `RaiseException` inside an active fiber, independent fibers on
worker threads, and deletion of the running fiber. It passes locally in the
ARM64 DBT and x86-64 interpreter, including cooperative quanta 1 and 64; two
additional opt-in two-worker parallel DBT runs pass as compatibility evidence
only and are not schedule-deterministic. No preemptive fiber scheduler,
commit-on-demand fiber stack growth, APC, Windows comparison, Xbox execution
or independent acceptance is claimed.

## GameInput v0 input path

The guest GameInput v0 COM subset is implemented over the deterministic
`xenora-gameinput` host model: current, next, previous and temporal readings
for synthetic gamepad, keyboard and mouse devices; device metadata and
app-local-id lookup; reference-counted reading/device objects; and explicit
scheduler-reentrant dispatcher callbacks with stop/unregister behavior. An
original freestanding PE32+ fixture checks exact public layouts, connection
enumeration, callback payloads and negative results under both the interpreter
and the ARM64 dynamic binary translator. The XInput slots mirror into the same
host model, and the session input publish path mirrors keyboard and mouse
state. This is synthetic host-input plumbing only: no physical HID
interception, Windows comparison, keyboard-layout translation, raw HID report,
haptic playback, force-feedback effect or commercial-title behavior is claimed.

## Synthetic frame pipeline

The [guest frame pipeline](runtime/guest-frame.md) is a second, synthetic guest
graphics interface beside the translated command path: heaps, views, mipmapped
textures, depth, instancing, multi-pass rendering and asynchronous submission
with fences, on a software reference and native Metal. Its shaders are authored
for Xenora; it translates no console shader and shows nothing about Xbox
hardware.

## Winsock overlapped loopback

The process-local Winsock loopback now supports bounded overlapped send and receive operations, socket IOCP association, `WSAGetOverlappedResult`, cancellation/close completion, and the `AcceptEx`, `ConnectEx` and `GetAcceptExSockaddrs` extension-function path. Original PE32+ witnesses pass through the cooperative scheduler under both the ARM64 DBT and the x86-64 interpreter at quanta 1 and 64, and through the experimental opt-in native parallel DBT scheduler with two workers at the same quanta. This remains loopback-only research behavior: no host socket, external network route, APC completion routine, production multicore networking, Windows comparison or Xbox execution is claimed.

## Local XUser and XGameSave persistence

Original compiled x86-64 witnesses now exercise the documented local offline
subset of `XUser` and `XGameSave` through both the ARM64 dynamic translator and
the interpreter entry path. One run writes two blobs atomically and a fresh
guest instance on the same explicit save root rereads them byte-for-byte;
negative witnesses cover callback cancellation, short buffers, invalid names,
failed-update rollback, deletion and expired handles. This is local storage
only: no Xbox Live authentication, cloud synchronization, service UI, real
XUIDs, authentic console container format or commercial-title compatibility is
implemented or claimed.

## Multi-group guest compute dispatch

The normal synthetic guest graphics services now record translated gfx1030
compute dispatches into existing command lists, with one constant buffer,
four read-only buffer slots and four unordered-access buffer slots (#2898).
The bounded compiler verifies a uniform runtime countdown, integer
operations and group-private LDS and barriers. The CPU reference and native
Metal execute complete groups.

On one Apple M1 Max with Metal API and shader validation, an original
freestanding PE recorded two dispatches over eight 64-thread groups
in a 2×2×2 grid. All 1,033 UAV words matched independently derived
wrapping arithmetic on the interpreter, ARM64 DBT reference and ARM64 DBT
Metal paths. A refused dynamic index left all UAVs unchanged. Three native
host tests also covered 32, 64, 128 and 256-thread groups, ordinary LDS stores,
barriers inside a uniform loop and checked faults. See the
[guest compute contract](runtime/guest-compute.md) and
`CLAIM-GUEST-COMPUTE-METAL` (class A).
This is local synthetic evidence. Game execution remains unsupported,
other Apple GPUs and Xbox compatibility remain unverified, and maintainer
acceptance is pending.

## Guest DirectStorage COM

The bounded `xenora-streaming` host model now has a guest COM adapter for the
public Windows memory-destination subset. An original freestanding PE32+
witness creates the factory without the Xbox console stub, opens a
memory-source queue and a file-source queue, transfers uncompressed, zlib and
raw LZ4 payloads from memory and from synthetic-drive files into guest buffers,
completes status entries, signals real guest events, cancels tagged requests,
retrieves error records, exercises a full queue and a released-object call, and
checks that an absolute traversal path cannot leave the guest drive. The same
image runs on both the ARM64 DBT and the x86-64 interpreter. This is synthetic
local evidence: no authentic Xbox `IDStorage*X` ABI, GPU/texture destination,
GDeflate/Zstandard decoding, application-defined decompression queue,
asynchronous worker scheduling or commercial-title compatibility is claimed.

## Metal ray tracing foundation

`xenora_metal::raytracing` detects `MTLDevice.supportsRaytracing`, builds
bounded triangle and instance acceleration structures and traces ray batches
from compute. On one Apple M1 Max with Metal API and shader validation, eight
native tests matched an independently written CPU reference within the
[documented tolerance](interfaces.md#native-metal-ray-tracing-xenora_metalraytracing).
The persistent backend now also serves the synthetic guest triangle ray
tracing ABI (#2888), with a deterministic software BVH for the reference
path and synchronous native BLAS/TLAS builds, traces and TLAS replacement
behind the Metal path. On one Apple M1 Max, the original PE witness matched
40 independently calculated hit records and 16 exact RGBA8 pixels across
the interpreter, ARM64 DBT reference and ARM64 DBT Metal paths. The focused
native ray tracing suite also passed 11 tests with API and shader validation,
including mirrored-instance culling, updates, handle lifetimes, count caps
and cumulative native allocation refusal/recovery. See the
[guest contract](runtime/guest-raytracing.md) and
`CLAIM-GUEST-RAYTRACING-METAL` (class A).
This evidence covers authored synthetic geometry on that GPU. Broader
Apple GPU behavior, dedicated ray tracing hardware, DXR and Xbox execution
remain unverified. Game execution remains unsupported, and maintainer
acceptance is pending.

## Guest package drive

An opt-in [guest package drive](runtime/package-vfs.md#guest-package-drive)
serves one host package directory to guest programs on `P:`, read-only or under
a copy-on-write overlay. An original x86-64 PE program passed its read, change,
persistence, refusal and C runtime scenarios on the interpreter and the ARM64
translator in local runs on Apple Silicon. A file holds at most 64 MiB and the
overlay 256 MiB and 4096 files. Independent acceptance and the human
host-filesystem security review are pending; there is no Windows or Xbox
comparison and no authentic package format.

## Guest WASAPI events, clock and capture

The bounded [WASAPI streams](runtime/xaudio2.md#wasapi-shared-streams) now
support event-driven buffering, `IAudioClock`, loopback capture of the final
mix and a synthetic capture device which is silent by default and never opens
the host microphone. An original PE32+ program passed locally under the
interpreter and under the ARM64 translator with a deterministic clock. Nothing
was run on a native audio device for these features or compared with Windows or
Xbox, and independent acceptance is pending (#2899).

## Guest DbgHelp diagnostics

The bounded `dbghelp.dll` registry subset now supports current-process symbol
sessions, PE module metadata, named export resolution, MSVC demangling,
AMD64 unwind-table stack walking, and `MiniDumpNormal` in the synthetic VFS.
An original Clang/LLD executable and companion DLL pass locally on the
interpreter and native ARM64 DBT, including cross-module `.pdata` unwind and
byte-level guest dump readback. The explicitly linked package also passes on
the DBT (class A, `CLAIM-GUEST-DBGHELP`). No PDB/DWARF or host-process access,
Windows or Xbox comparison, or commercial game execution is supported.
Independent maintainer acceptance remains pending. See
[Guest DbgHelp diagnostics](runtime/dbghelp.md).

## WinINet URL, cookie and shell-link core

The pure `xenora-win-inet-shell` crate now covers RFC 3986 URL parsing and
resolution, RFC 6265 cookies, MIME sniffing, a bounded URL cache, byte-exact
`[MS-SHLLINK]` shell links and the exact 152-byte `OPENFILENAME` record. An
independent Python oracle cross-checks URL, cookie, MIME and `.lnk` cases. The
loader adds a bounded `wininet.dll` URL/cookie/cleartext-loopback-HTTP slice, a
synthetic-choice `comdlg32.dll`, and `powrprof.dll`, `netapi32.dll`,
`userenv.dll` and `wtsapi32.dll`. A bounded `urlmon.dll` adds `FindMimeFromData`,
URL parsing/combination and `file://`/loopback-HTTP downloads to the synthetic
drive. All 195 entry points of those seven modules are declared in
`crates/loader/runtime/services.txt` with typed Win64 signatures and handlers,
so `runtime_table.rs` and the runtime inventory are generated from one source.
The crate's 38 tests pass, and the eighteen guest tests in
`runtime_wininet_system` pass on native ARM64 macOS. They use the synthetic PE
dispatch path, not a Clang/LLD witness. `urlmon` monikers and binding callbacks,
`IShellLink`, PIDLs and shell operations, and the PE32+ witnesses remain
unimplemented. See
[WinINet, URL and shell-link core](runtime/wininet.md).

## Remaining work

- Native parallel guest execution is present only as an experimental opt-in
  integration (`Scheduler::run_parallel`, `--parallel-workers`). It uses
  worker-local DBT arenas and a conservative process-wide checked-memory
  boundary; pure register-only translated work can overlap, but memory,
  atomics, translation probes and service calls serialize. Correctness
  witnesses now pass with one, two, four and eight workers, while local release
  medians on one Apple M1 Max show the memory-writing fixed workload slowing
  from about 22-23 ms cooperatively to about 36/66/65 ms with 2/4/8 native
  workers. Before it can be treated as a production multicore runtime it still
  needs a realtime in-block executable-memory mutation retirement gate, a
  page-granular memory model, audio integration, package startup support,
  priority/affinity modeling and independent validation.

See the [current limitations](../README.md#current-limitations) for the outstanding items. The active research steps are: finish the remaining RDNA2 wave execution and mesh stages, translated texture sampling, broader resource binding and synchronization. Close independent claims, status, history and review findings against the current candidates, and verify the [runtime redistribution blockers](licenses.md#runtime-redistribution-review) before closing the redistribution gate (G11).
