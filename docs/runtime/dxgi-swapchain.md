# Guest DXGI swapchains

The loader implements a bounded subset of the public Windows DirectX Graphics
Infrastructure (DXGI) interfaces over Xenora's synthetic USER32 window
model and [`xenora_graphics.dll`](guest-graphics.md) command queues. The
interfaces use the Win64 calling convention and guest-memory COM vtables.
They support original research programs using Xenora's graphics ABI. Game
execution and Xbox compatibility remain unsupported.

## Factories, adapters and output

`dxgi.dll` registers `CreateDXGIFactory`, `CreateDXGIFactory1` and
`CreateDXGIFactory2`. The factory supports the `IDXGIFactory` through
`IDXGIFactory5` interface identities. Creation accepts zero flags. The
Factory5 CheckFeatureSupport call returns FALSE for PRESENT_ALLOW_TEARING. The factory
exposes one synthetic adapter at index zero via `EnumAdapters`, `EnumAdapters1`
and `EnumAdapterByLuid`. The adapter supports `IDXGIAdapter`, `IDXGIAdapter1`
and `IDXGIAdapter2`. `GetDesc`, `GetDesc1` and `GetDesc2` write 304-, 312-
and 320-byte Win64 descriptors. The adapter name is Apple Silicon (Xenora),
with a synthetic LUID, the software adapter flag and zero PCI identity and
memory-reporting fields. It represents a virtual adapter even when drawing on
native Metal. The one output describes USER32's synthetic 1920 × 1080 primary
monitor. For RGBA8 and BGRA8, GetDisplayModeList exposes six synthetic
progressive modes at 60/1 Hz (640×480, 800×600, 1024×768, 1280×720,
1600×900, 1920×1080). It supports count queries and reports insufficient
capacity. FindClosestMatchingMode ranks these modes by resolution distance
and resolves the admitted default fields deterministically; a live D3D11
device permits the unknown-format request.
`WaitForVBlank` cooperatively waits 17 milliseconds on the guest scheduler;
this relative interval is a synthetic cadence and uses no display timing.

`MakeWindowAssociation` validates the documented window-association flag bits
and a live guest window handle (`HWND`). `GetWindowAssociation` returns zero
once that window is destroyed. `IsCurrent` reports true for a live factory.
`QueryInterface`, `AddRef`, `Release` and `GetParent` preserve the object's
identity and parent ownership. Each process has a bounded pool of object
identities (at most 1,024 allocations). A released address cannot resolve to
an unrelated object. Repeated acquisitions of a back-buffer within one resource
generation reuse its surface identity; replacement retires the previous
generation.

## Swapchain creation

`IDXGIFactory2::CreateSwapChainForHwnd` takes a live `HWND`, an opaque direct
command-queue handle produced by `XenoraCreateCommandQueue` or a live
D3D11 device from its enumerated adapter, a pointer to the 48-byte
`DXGI_SWAP_CHAIN_DESC1`, optional windowed fullscreen description, null
output restriction, and a writable result pointer. The D3D11 path retains the
controlling device. Exclusive fullscreen is unsupported.
The supported descriptor fields are:

| Field | Admitted values |
| --- | --- |
| Width, Height | 1–512 pixels per axis for Xenora direct queues; 1–2048 for D3D11 devices; zero takes that dimension from the current client rectangle |
| Format | `R8G8B8A8_UNORM` (28), `B8G8R8A8_UNORM` (87) |
| Stereo | `FALSE` |
| SampleDesc | Count 1, Quality 0 |
| BufferUsage | `DXGI_USAGE_RENDER_TARGET_OUTPUT` |
| BufferCount | 2 or 3 |
| Scaling | `STRETCH` or `NONE` |
| SwapEffect | `FLIP_SEQUENTIAL` or `FLIP_DISCARD` |
| AlphaMode | `UNSPECIFIED` or `IGNORE` |
| Flags | Zero or `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT` |

One live swapchain is permitted for each window. The graphics context bounds
its swapchain resources to 96 back-buffers and 96 MiB of aggregate logical
RGBA8 backing. D3D11 permits larger individual buffers within that budget. This bounds only
the synthetic resource allocation; actual host unified-memory capacity
remains unknown to the DXGI descriptors, which report zero memory metrics. The adapter exposes
`IDXGISwapChain` through `IDXGISwapChain3`, including the inherited vtable
slots. Calls outside the implemented subset return an explicit unsupported
result where their return type permits one.

## Drawing, presenting and resizing

`GetBuffer` validates the index and requested interface identity. It returns
an `IDXGISurface` object whose guest address is also a recognized resource
alias in the synthetic graphics command path. The alias is valid while its
COM reference count is positive. Both admitted formats use tightly packed
logical RGBA8 resource bytes. The declared DXGI format survives in descriptors
and capture metadata. The BGRA format does not imply native BGRA guest byte
layout, and this standalone synthetic surface alias implements the DXGI
surface interface. A D3D11 swapchain created using either
`D3D11CreateDeviceAndSwapChain` or `CreateSwapChainForHwnd` has a separate
logical texture identity and internal surface lease, with
D3D11 back-buffer rotation and render-target unbinding. See the
[guest D3D11 runtime contract](d3d11-dxbc.md).

The guest records and executes its drawing commands in the associated direct
queue, then calls `Present` or `Present1`. `Present1` accepts a readable
32-byte `DXGI_PRESENT_PARAMETERS`. A flip-sequential chain with a preceding
full frame admits up to 64 in-bounds dirty rectangles and an optional scroll
rectangle with a signed offset. The logical result starts from the preceding
coherent frame, scrolls its defined source region and overlays dirty pixels
from the current buffer. Partial presentation requires a full initial frame
after creation or resize and is invalid for flip-discard chains. Presentation
validates the live window, supported flags and interval, and the current
back-buffer resource state. Successful submission makes the selected
buffer observable, updates the present and synthetic refresh counters and
advances `GetCurrentBackBufferIndex` modulo the buffer count. The guest can
read the legacy and modern descriptions, window, last present count and
32-byte `DXGI_FRAME_STATISTICS`. Its QPC timestamp comes from the guest clock;
there is no physical refresh or GPU timestamp measurement. `Present` and
`Present1` with interval 1–4 and zero flags cooperatively wait 17 milliseconds
per interval before recording the presentation. Interval zero,
`DXGI_PRESENT_TEST` and `DXGI_PRESENT_DO_NOT_WAIT` bypass that delay.
`DXGI_PRESENT_TEST` checks admissibility without advancing the index, counters
or frame history.

When enabled, the frame-latency waitable handle is backed by the process's
kernel-object model and accepted by `WaitForSingleObject`. The default maximum
latency is one and `SetMaximumFrameLatency` admits values 1–3. Presentation
is synchronous and returns a logical credit; the waitable handle represents
this bounded cooperative model, with no asynchronous compositor pacing. The
handle is a wait-access-only counting semaphore. The guest may close it;
closing it does not release the swapchain or its internal credit state.

After a USER32 resize, `ResizeBuffers` can take new dimensions or derive them
from the current client rectangle. A zero buffer count or zero format retains
the current value. The creation flags must remain unchanged. Any live surface
reference or recorded command-list reference to an old buffer prevents
replacement. Once the references are released, the runtime allocates new
resources and replaces the old buffers, resets the index to zero and keeps the
cumulative present statistics. A successful resize also clears the preceding coherent image used for partial presentation. A failed resize preserves the old resources.
A destroyed window prevents further presentation and resizing.
ResizeTarget updates the caller-owned synthetic client geometry (up to
1920 by 1080) and sends WM_SIZE synchronously. The back-buffer extent changes
only through ResizeBuffers.

## Host observation and native presentation

The graphics context records up to sixteen recent successful explicit
presentations within a 64 MiB pixel-history budget, with sequence, dimensions, declared format, backend and owned
RGBA8 pixels, along with a total count. The software-reference mode publishes
these bytes deterministically. Local CPU tests cover partial-present parsing and composition, while a native Metal test checks the composed 4-by-2 texture against independently expected pixels (CLAIM-DXGI-PARTIAL-PRESENT-LOCAL). In native Metal mode the CLI installs a
`MetalGuestPresenter`. Its worker owns headless `MetalPresenter` rings,
uploads the logical RGBA8 image to a Metal texture, and encodes a native blit
to the ring texture. It waits for checked GPU completion and reads back that
texture before recording a frame. The adapter recreates rings at a new
extent after completing earlier submissions and releases them with the chain.
The existing `MetalPresenter` three-frame limit applies. This is an explicit
presentation path from rendered bytes, with a CPU-visible transfer between
render and present; it does not establish a zero-copy render-to-drawable path.

The CLI graphics trace reports the count and last explicit swapchain sequence,
identity, dimensions and format. The most recently presented frame is also
published through the existing graphics observation state. These are headless
synthetic captures. The guest `HWND` does not create a macOS native window,
and there is no physical scan-out, tearing, fullscreen, composition, swapchain
color-space selection or public surface mapping.

## Reproduce the original guest witness

`fixtures/pe/guest-dxgi-present.c` is an original PE32+ x86-64 guest. Its
freestanding build script uses native Clang and LLD tools without a Windows
SDK. The test target checks six analytically derived images, the first five at
128 × 96 in RGBA8 and the last at 160 × 120 after a window resize and DXGI
format change to BGRA8 (with logical RGBA8 capture bytes). Each image has a
known constant-buffer color in the left half and opaque black in the right
half. The guest exercises COM lifetime, descriptor readback, `Present1`,
non-mutating `DXGI_PRESENT_TEST`, latency waits and handle closure, queue
lifetime, failed resize with a live surface, stale address rejection after
resize, 1,100 repeated balanced surface acquisitions and invalid-call
handling. It checks that the last presentation state advances only for an
actual `Present` or `Present1`. It checks a QPC delta of at least 340,000 ticks between consecutive
presentations, covering the synthetic output wait and present pacing.

```sh
fixtures/pe/build-guest-dxgi-present.sh --check
cargo test --locked -p xenora-loader --test dxgi_swapchain_present
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-loader --features gpu-tests --test dxgi_swapchain_present -- --test-threads=1
```

The first Cargo command runs the software reference on both the interpreter
and the ARM64 dynamic binary translator (DBT). The feature-enabled command
also exercises native Metal rendering and presentation on the DBT. The test
compares captured pixels with independently calculated per-pixel expectations.
The local CPU regression command
`cargo test --locked -p xenora-loader --test dxgi_swapchain_present --test user32_unicode_and_state --test translated_guest_mrt`
passed all six tests without skips (one DXGI, four USER32 and one translated
attachment test). The validation-enabled DXGI test command passed both tests
without skips on Apple M1 Max (macOS 27.2.1), confirming exact pixel
readback (class A local synthetic evidence, CLAIM-GUEST-DXGI-PRESENT).
The full native Metal suite passed 243 tests, with 10
pre-existing ignored tests. A focused native presentation adapter check under
both Metal validation environment variables reported zero leaks (zero bytes)
using macOS `leaks --atExit`. The full DBT and native Metal guest test also
passed, but the process-wide leak tool exited with status 1, reporting 74
allocations totaling 3,136 bytes. Their reported allocation stacks were in
`gameinput_v0::register`, with no Metal or DXGI roots. The software reference
test passed as well, with leak-tool exit status 1 and 148 allocations totaling
6,272 bytes across two registry registrations. The per-registry result was
identical to the Metal test (74 allocations and 3,136 bytes), with all
reported allocation roots in GameInput v0 registration. The isolated adapter
measurement is therefore scoped to that test, without a process-wide
zero-leak claim.

The original guest also ran locally through the production CLI on both
backends. With the CLI built, reproduce these runs using:

```sh
xenora run --pe fixtures/pe/guest-dxgi-present.exe --experimental --graphics-backend reference --trace --max-steps 2000000
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 xenora run --pe fixtures/pe/guest-dxgi-present.exe --experimental --graphics-backend metal --trace --max-steps 2000000
```

Both runs reached `ProcessExit(0)` and the DXGI trace reported `frames=6`,
`last_sequence=6`, `width=160`, `height=120` and `format=87`, with the
selected backend named in the trace.

## Public specifications

The interface inheritance, identifiers, descriptors and method contracts are
based on Microsoft's public documentation, with the published Win32 metadata
headers as the primary source for interface identifiers and vtable order. The resource, synthetic-display,
latency and host presentation policies are Xenora-specific. These sources
establish public Windows API definitions, not the Xbox graphics ABI.

- [DXGI header](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/)
- [DXGI 1.2 header](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_2/)
- [DXGI 1.3 header](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_3/)
- [DXGI 1.4 header](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_4/)
- [DXGI format definitions](https://learn.microsoft.com/en-us/windows/win32/api/dxgiformat/)
- [Public Win32 metadata DXGI header](https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/shared/dxgi.h)
- [Public Win32 metadata DXGI 1.2 header](https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/shared/dxgi1_2.h)
- [Public Win32 metadata DXGI 1.3 header](https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/shared/dxgi1_3.h)
- [Public Win32 metadata DXGI 1.4 header](https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/shared/dxgi1_4.h)
- [DXGI type definitions](https://learn.microsoft.com/en-us/windows/win32/api/dxgitype/)
- [ResizeBuffers reference](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-idxgiswapchain-resizebuffers)
- [Frame-latency waitable object reference](https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_3/nf-dxgi1_3-idxgiswapchain2-getframelatencywaitableobject)

The corrected documented subset received independent static review of claims
and semantics. Independent runtime reruns and formal maintainer acceptance
are pending. Windows and Xbox hardware comparison remain unverified.
