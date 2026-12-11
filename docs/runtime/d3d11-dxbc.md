# Guest Direct3D 11 and DXBC execution

Xenora exposes original, bounded desktop Direct3D 11 (D3D11) guest services
for authored PE32+ x86-64 programs. The device and immediate or deferred contexts consume
Shader Model 5.0 DirectX Bytecode (DXBC). The reference interpreter executes
the admitted shader and graphics state on the CPU. Hosted native execution
generates Metal Shading Language (MSL), runs the same resource snapshots on
Apple Silicon Metal and compares their readback with the reference before
committing the result.

## Device and object model

`d3d11.dll!D3D11CreateDevice` supports the synthetic hardware driver and SDK
version 7. A caller can also pass an adapter acquired from the synthetic DXGI
factory with the documented unknown driver type. The default feature level is the bounded
11.0 profile. An explicit list selects 11.0 when present, in caller preference
order. Unknown SDK versions, invalid driver/adapter combinations, unsupported
creation flags and malformed output pointers return HRESULTs. Feature-only
probes are supported. Feature level 11.0 identifies the admitted synthetic
shader profile and carries no full Windows hardware capability certification.
`CheckFormatSupport` reports the admitted input-layout, render-target, depth/stencil, mip, sampling and storage operations. `CheckFeatureSupport` exposes the documented threading and D3D11 options records. The grouped D3D11.1 optional features remain conservatively unadvertised where the group is incomplete.

The variant `D3D11CreateDeviceAndSwapChain` creates a synthetic USER32
windowed, two- or three-buffer DXGI flip swapchain. It supports RGBA8 and BGRA8
formats at dimensions from 1 to 2048 pixels, one sample per pixel, and a
render-target output. Fullscreen, legacy discard effects, multisampling and
additional flags are outside this interface. The device exposes a separate
IDXGIDevice interface pointer with a single controlling IUnknown. Its adapter
and factory identities are shared with the swapchain. The same D3D11 device
can be passed to `IDXGIFactory2::CreateSwapChainForHwnd`.

The Win64 virtual method table (vtable) follows the public interface
inheritance and ordering. ID3D11Device has 43 base slots and ID3D11Device1
adds seven. ID3D11DeviceContext has 115 base slots and ID3D11DeviceContext1
adds nineteen. The additional interfaces expose creation and acquisition of
contexts, BlendState1 with logic operations disabled and constant-buffer
range setters/getters. Each resource, view,
state, command list and query includes its inherited interfaces.
The device, children, views and immediate-context bindings retain references
to their owners or resources. Released guest identities are reserved to
prevent accidental reuse. The immediate context can be reacquired at the same identity with its
bindings and private data while a direct device reference remains. If the
device is retained exclusively through other children or a swapchain, the
runtime retires dormant context state to break reference cycles. Private byte data is bounded to 4 KiB per object. Interface-valued
private data is unsupported.

Unsupported HRESULT methods return explicit failures. A void or scalar
method has no HRESULT return channel, so invalid or unsupported calls stop the
guest with a corresponding process-exit status. Geometry, hull and domain
shaders, class linkage, shared resources, unsupported optional D3D11.1
methods and additional interface versions remain outside the admitted profile.

## Resources and context

The runtime supports these resource and binding operations:

| Guest operation | Admitted contract |
| --- | --- |
| CreateBuffer | Default, immutable, dynamic and staging buffers. Vertex, index, constant and structured/raw shader-resource and unordered-access views. Constant buffers are aligned to 16 bytes and at most 64 KiB. |
| CreateTexture1D, CreateTexture2D, CreateTexture3D | Bounded mip chains, arrays, cube faces and volume storage, one sample, RGBA8/BGRA8, R32 float/integer/typeless, D32/D24S8 depth, R8, HDR packed/float and BC formats. Initialization and updates check row and volume slice pitches. Block-compressed base extents are four-aligned; smaller mips have rounded block pitches. |
| CreateInputLayout | Checked DXBC signature, case-insensitive ASCII semantic name and exact index, type/mask and aligned offset validation. Up to 16 input elements with disjoint component masks gather eight ordinary registers. Per-vertex and per-instance streams retain their declared step rates and exact integer bits. |
| CreateVertexShader, CreatePixelShader, CreateComputeShader | Checked container extent, chunk overlap, retail DXBC digest, signatures and stage; the supported execution subset is validated before native submission. |
| CreateRenderTargetView, CreateDepthStencilView, CreateShaderResourceView, CreateUnorderedAccessView | Resource identity, owner, format and bind flags, with bounded buffer ranges, selected texture mip/array ranges and volume W ranges. R32 typeless with explicit D32_FLOAT and R32_FLOAT views supports the depth comparison path. Append/counter views carry a hidden count; order-preserving counter views can be updated by an admitted single-invocation shader. |
| Map/Unmap | Independent bounded subresource mappings for staging read/write/read-write and dynamic write-discard. Immediate dynamic vertex/index write-no-overwrite is synchronous; DO_NOT_WAIT observes the same completed-work model. Deferred dynamic writes snapshot their backing and replay captured bytes. |
| UpdateSubresource, CopyResource, CopySubresourceRegion | Checked subresource, box, block alignment, pitch, format and size; mapped or immutable destination restrictions. Deferred uploads and copies retain captured inputs. |
| GenerateMips, CopyStructureCount | Deterministic box mip generation for admitted 2D RGBA8/BGRA8 and packed float storage; native Metal mip generation is compared level-by-level when selected. CopyStructureCount transfers an initialized or shader-updated view counter to an aligned buffer word. Single-invocation order-preserving allocation and consumption are admitted; unordered append views and concurrent counter allocation are outside this slice. |
| IA/VS/PS/CS/RS/OM setters | Context retains bound objects, validates types, dimensions and device ownership, and clears conflicting input bindings when an overlapping output is selected. Constant-buffer range selection uses 16-constant (256-byte) granularity. |
| ClearRenderTargetView, ClearDepthStencilView | Exact packed color and depth/stencil writes to live resources. |
| Draw, DrawIndexed, DrawInstanced, DrawIndexedInstanced, indirect draws and dispatch | Synchronous bounded execution with immediate resource updates, or deferred recording. Indexed draws use 16- or 32-bit indices. Indirect buffers require the draw-arguments flag and a checked aligned range. Instanced input is preflighted into bounded instance-major vertex snapshots. Metal submits a native indexed instanced draw. Registers that can be factored into per-vertex or per-instance streams bind through a native vertex descriptor; mixed-rate register snapshots use explicit indexed fetches. |
| Flush | No outstanding immediate work in this synchronous execution model. |

Each resource is at most 64 MiB, with a total of 128 MiB of resource storage
per process; texture dimensions are at most 4096 for storage. The object
identity table admits at most 4096 identities over the process lifetime,
including retired identities. The context records resource
binding conflicts in a process-local diagnostic counter. Unsupported
formats, subresources, shader operators or pipeline states are refused
explicitly.

## Deferred contexts and queries

A deferred context captures the admitted pipeline state and commands into
a command list, retaining the referenced bindings, resources and query objects.
The recorded operations include state setters, draws, dispatches, clears,
resource copies, uploads and mip generation. CPU upload bytes are captured
when recorded. A command list can be replayed repeatedly on the immediate
context of its creating device. Deferred-to-deferred merging is unsupported. Finish and Execute honor the admitted restore
flags; clearing the state releases bindings. Invalid, retired and foreign-device
identities are rejected. Mapping on a deferred context is limited to dynamic
write-discard and write-no-overwrite after a same-list discard. Outstanding
maps prevent FinishCommandList. Unsupported methods fail explicitly.

EVENT, OCCLUSION, OCCLUSION_PREDICATE, TIMESTAMP, TIMESTAMP_DISJOINT
and PIPELINE_STATISTICS queries follow the admitted Begin/End/GetData lifecycle. Occlusion counts
samples passing the reference raster and native Metal visibility count.
Timestamps use the deterministic guest performance clock at 10 MHz and
disjoint queries describe that synthetic clock. They are not physical GPU
timestamp measurements. Uncompleted queries return S_FALSE. Predication
uses a completed predicate. Pipeline statistics report the actual logical
reference stage invocation counts, including expanded vertex processing,
clipping, pixel-shader execution and compute lanes. Native hardware
pipeline-statistics counters and asynchronous GPU query completion remain
outside this profile.

## Shader execution

Compute admits complete three-dimensional threadgroups, up to 256 threads
per group, with constant buffers b0–b7, typed/raw/structured buffer or sampled
texture shader resource views t0–t7, samplers s0–s7 and lane-owned raw or
structured unordered access views u0–u7. Explicit LOD, explicit 2D gradients,
level-zero comparison sampling and texture dimension queries use independent
stage-local snapshots. Sampled compute with hidden counter UAVs remains
outside the admitted profile. Structured buffers admit DWORD-aligned strides of 4–2048 bytes; views must match the shader declaration and contain whole records. The interpreted shader checks memory, instruction and loop budgets
and group synchronization. Independent sparse raw and structured TGSM registers g0–g7, bounded
returning and non-returning atomics and lane-local UAV atomics are admitted
where the reference can prove deterministic ordering. The multi-slot
generated MSL uses eight buffers per resource class. Each aperture and dispatch has at most 65,536 words or
lanes. All staged UAV words must compare exactly to the reference before
publication. The order-preserving `_opc` UAV declaration admits single-invocation
`imm_atomic_alloc` or `imm_atomic_consume` with unsigned wrap and the
documented old/new result. GPU staging keeps the hidden counter outside
the shader-addressable record range, compares its final value with the CPU,
and publishes the count to the live view. Raw and structured stores admit x, xy, xyz and xyzw masks. A compute lane
owns its structured record or a contiguous raw word range sized by the
slot’s widest store. Accesses beyond those ranges, unordered append views
and nondeterministic cross-lane UAV races remain outside the admitted profile.
An out-of-aperture store refuses the entire preflight before any GPU or guest
write. Public SM5 raw stores can instead preserve in-bounds portions of a
partially out-of-bounds vector store.

Raster accepts bounded triangle lists of up to 1023 gathered vertices and
color/depth targets at most 2048 by 2048. Vertex and pixel constant buffers
admit b0–b7 with separate byte apertures. Up to eight ordinary vertex input
registers support per-vertex and per-instance gathering. Dedicated
SV_VertexID and SV_InstanceID registers receive the documented draw-local IDs,
including raw indices for indexed draws; fetch base offsets remain separate.
Metal’s native indexed draw uses `instanceCount`. The vertex descriptor consumes independent per-vertex and per-instance streams of preflighted DWORD values when their rates can be factored by register.
Vertex outputs o1–o8 link to pixel inputs v0–v7 with checked signature metadata and independent interpolation modes. The front-face system value can occupy v8 alongside all eight varyings.
The output merger supports up to four contiguous RGBA8/BGRA8, R8_UNORM,
R32_FLOAT, R16G16B16A16_FLOAT and R11G11B10_FLOAT render targets with
independent blend and write masks, or a depth-only pass. The admitted blend
equations and typed formats compare packed bytes exactly.

The depth/stencil states include front/back comparison, stencil updates with
read and write masks, D32 float and D24 normalized depth. The native D24 path
converts to depth32/stencil8 and converts readback to packed D24S8. Constant
and slope-scaled depth bias use a signed clamp and require representable,
uniform native bias units across a draw. Explicit pixel depth output is
supported separately. Native precision-sensitive cases that differ from the
reference are refused. The aliased wireframe profile uses original triangle
edges and native Metal line fill. It admits unclipped nondegenerate triangles
with uniform consumed varyings, and refuses ambiguous overlapping edge coverage,
derivatives, depth bias and front-face input in this line mode. Solid
single-sample triangles accept the line-mode flags that do not affect their
coverage. Multisample targets and antialiased or quadrilateral wireframe
lines are outside this profile.

Vertex and pixel texture t0–t7 and sampler s0–s7 slots are independent.
Both graphics stages also admit read-only typed, raw and structured buffer
views with independent t-slot apertures, checked record strides and bufinfo.
Typed Buffer views accept uniform numeric return declarations and preserve
32-bit float and integer payloads, expand the
admitted RGBA8 normalized/integer formats, and fill missing channels with
zero and the correctly typed alpha one. The view-relative range determines
the canonical DWORD4 elements consumed by CPU and Metal `ld`.
Absent declared resources and out-of-aperture shader reads are rejected
in preflight. The public Direct3D runtime defines zero for many such reads. The vertex and compute stages admit explicit-LOD and 2D gradient sampling,
level-zero depth comparison and texture dimension queries. UNORM BC1/2/3/4/5/7 and signed
BC4/5 and BC6H blocks are decoded using the existing Xenora codecs into
logical RGBA8 or floating-point snapshots. BC1/2/3/7 sRGB 2D views decode to
linear RGBA32 float snapshots before filtering, preserving linear alpha.
Native linear float32 filtering requires the corresponding Metal capability.
Typed HDR/scalar 2D textures retain their admitted floating-point values.
The dimensional path supports Texture1D, Texture2DArray, TextureCube and
Texture3D with explicit LOD. Logical 1D textures use height-one native
Metal 2D textures to support explicit mip sampling. Cube projection follows
D3D’s Z, Y, X tie priority. For native sampling the generated MSL adjusts
the lower-priority tied components by one ULP toward zero. Linear cross-face
taps are remapped to adjacent faces, and the CPU uses the specified three-texel
corner average. Local tests passed for a face tie, a cross-face edge and a
corner with compatible weights. Precision-sensitive disagreements remain
explicit failures.

Sampling supports point/linear filtering, clamp, wrap, mirror, mirror-once and border addresses using the three native Metal border colors. Sampler LOD ranges and bias affect mip selection; generated shader bias operands work on earlier Apple GPU families without requiring native sampler-bias state. sample_l admits explicit LOD. sample_d accepts
checked 2D gradients, while sample_b and implicit mip selection admit
top-level quad derivatives. gather4 admits the 2D mip-zero profile;
comparison sample_c and sample_c_lz use an R32_FLOAT depth snapshot and
point or linear percentage-closer filtering. The admitted derivative
operators evaluate flat, affine or perspective-correct interpolation of declared
inputs v0–v7 at 2-by-2 helper positions before discard or divergence. Computed
temporary values and computed 2D sampling coordinates replay a straight-line
shader prefix at all four helper positions when gradients are required. A
plain sample of a one-level view needs no helper replay. Xenora selects
even-aligned quads and the top row or left column for coarse derivatives.
The public SM5 specification leaves those choices to the implementation.
Fine derivatives use the current row or column. The reference and Metal
paths both start from existing attachments and preserve pixels outside
coverage, scissor and successful depth/stencil tests. Library, pipeline,
execution and differential errors are explicit failures.

Pixel-shader raw and structured UAVs use OM slots following the bound
color attachments. The bounded solid raster path admits shaders without
depth/stencil tests, discard, explicit depth output or implicit derivatives.
Preflight checks exclusive raw words or structured records across actual
fragment invocations. The public Metal programming guide specifies suppressed helper-thread
writes, and local native tests compare all UAV and attachment results with
the reference before publication.

Remaining boundaries include limited blend/filter/address cases, arbitrary border colors, divergent derivative quads, precision-sensitive cube
sampling, 1D-array and cube-array shader sampling, typed compressed views
beyond the admitted 2D profile, unordered append and concurrent counter operations,
geometry/tessellation stages, general wireframe, multisample resolve and
depth-clamp mode. Guest vertex data is gathered and checked before native submission; mixed-rate registers use preassembled explicit fetches.

## DXGI presentation

The D3D11 logical back buffer zero provides a controlling texture identity
across physical buffer rotations. GetBuffer admits the texture, resource,
device-child and IUnknown interfaces through that identity. An internal DXGI
surface lease keeps the chain alive while its texture or a view is referenced.
The public IDXGISurface tear-off on a D3D11 texture is unsupported. The
existing standalone synthetic DXGI surface path remains available for
Direct2D and other original fixtures.

Color writes flow through the live DXGI resource alias. Present publishes
the current frame and rotates the logical texture backing. A successful flip
unbinds render-target views of the presented back buffer; a test-only present
does not rotate or unbind. The native backend uses the existing
MetalGuestPresenter for headless frame upload, blit and readback. Graphics
and DXGI objects are synchronously released after their retained references
reach zero.

## Original fixtures and local evidence

The original `fixtures/pe/d3d11-dxbc/witness.c` is built with native ARM64
Clang and LLD as an unprotected PE32+ x86-64 guest. Its reproducible
structured-UAV shader uses a separate bias constant and input buffer.
The eight independently derived output words are
`[50, 51, 52, 52, 64, 58, 62, 61]`. Each of the two presented 8-by-8
frames is checked pixel by pixel. The first keeps the clear color on the
discarded left half and displays green/white on the right. A later red
triangle fails depth comparison behind the first. On the next physical back
buffer, the same logical texture produces a red right half with a fresh depth
clear. The guest also covers transfer and mapping failures, ranged copies,
shader/signature rejection, private data, identity and resource reference
counts, context reacquisition, conflict unbinding and test-only presentation.

The interpreter and ARM64 dynamic binary translator each passed at scheduler
quanta 1 and 64. All four combinations also passed on the native Metal path,
with the API and shader validation layers enabled. Separate original SM5
raster known-answer tests checked D24S8 depth/stencil preservation, scissor,
nontrivial alpha blending and channel masks, plus four point/linear
clamp/wrap cases. These are Class A local synthetic results on Apple M1 Max.
Independent static reviewers derived Win64 COM slot layouts and the shader
expected words and images from public documentation. Independent native
runtime reruns and maintainer acceptance remain pending. Windows and Xbox
hardware comparison and commercial game execution remain unsupported.

```sh
export CARGO_BUILD_JOBS=2
fixtures/pe/d3d11-dxbc/build.sh --check
cargo test --locked -p xenora-loader --test guest_d3d11_dxbc --test dxgi_swapchain_present
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-loader --features gpu-tests --test guest_d3d11_dxbc --test dxgi_swapchain_present -- --test-threads=1
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-dxbc --features gpu-tests -- --test-threads=1
```

Claim record: CLAIM-D3D11-DXBC-LOCAL.

The separate original `fixtures/pe/d3d11-game-pipeline/` witness joins four
passes in one 128-by-128 windowed swapchain. A deterministic one-lane compute
shader allocates two elements through an order-preserving UAV counter
initialized to zero and records the returned indices. CopyStructureCount
transfers the resulting count of two into the indirect dispatch argument buffer. The three-dimensional indirect compute dispatch sums eight lanes of shared
memory per group using integer atomics and a group barrier, then emits the
instance stream. The instance data passes directly through a resource copy. A biased
D32 shadow pass feeds a deferred indexed-instanced draw with two simultaneous
render targets, BC1 mip selection from affine derivatives plus sampler LOD bias, shadow comparison,
D24S8 stencil and independent write masks. The final pass samples both targets
and presents one frame. It also exercises typed HDR storage and mip generation,
constant-buffer ranges, command-list replay and ownership, predication, query
lifetimes and incompatible calls. An isolated compute dispatch samples
mip one from t6/s3 and writes four expected words (0, 0, 0x3f800000, 0)
through one xyzw raw store. Two isolated full-screen draws bind t5–t7
and s3 independently in both graphics stages. The non-indexed and indexed
indirect argument records use nonzero byte offsets. The indexed record
selects a nonzero start index and a signed negative base vertex. Both draws use explicit vertex mip
selection, typed/raw/structured view ranges, and a BC1 sRGB texel.
The guest checks all 16,384 pixels against independently derived RGBA8
(186, 121, 186, 255). Pixel UAV slots u1 and u2 write one raw index
and one two-word structured record per covered pixel. The first indirect draw adds seven to the initial structured counter of 13.
A distinct typed view supplies an increment of eight for the second draw,
which stores the preceding value of 20 and leaves the final record (28, 20). The guest checks
all 16,384 raw words, 32,768 structured words and the surrounding guards.

The guest checks its UAV words, attachment bytes, occlusion, event, pipeline
statistics and synthetic-clock timestamps against analytic expectations. The
host test independently checks all 16,384 presented pixels. The three separate
negative PE images cover retired lists, foreign devices and incompatible
attachment extents. The public command-list contract permits replay of a live
list, which the positive witness also exercises. The witness runs on both CPU
engines at quanta 1 and 64. The local native Metal validation variant also
passed every engine and quantum on Apple M1 Max.

Claim record: CLAIM-D3D11-GAME-PIPELINE-LOCAL.

```sh
fixtures/pe/d3d11-game-pipeline/build.sh --check
cargo test --locked -p xenora-loader --test guest_d3d11_game_pipeline
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-loader --features gpu-tests --test guest_d3d11_game_pipeline -- --test-threads=1
```

## Public ABI sources

- [D3D11 device](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nn-d3d11-id3d11device) and [immediate context](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nn-d3d11-id3d11devicecontext)
- [D3D11CreateDevice](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-d3d11createdevice) and [D3D11CreateDeviceAndSwapChain](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-d3d11createdeviceandswapchain)
- [Public Microsoft Win32 metadata D3D11 header](https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/um/d3d11.h) and [DXGI header](https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/shared/dxgi.h)
- [D3D11.3 functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
- [D3D11 shader assembly structured UAV declaration](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dcl-uav-structured--sm5---asm-) and [structured store](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/store-structured--sm5---asm-)
- [Typed Buffer load](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/ld--sm4---asm-), [buffer view element count](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/bufinfo---sm5---asm-), [SM5 raw store](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/store-raw--sm5---asm-) and [structured store](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/store-structured--sm5---asm-)
- [Metal Programming Guide, helper threads](https://developer.apple.com/library/archive/documentation/Miscellaneous/Conceptual/MetalProgrammingGuide/WhatsNewiniOS10tvOS10andOSX1012/WhatsNewiniOS10tvOS10andOSX1012.html)
- [SM5 counter declaration](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dcl-uav-structured--sm5---asm-), [allocation](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/imm-atomic-alloc--sm5---asm-) and [consumption](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/imm-atomic-consume--sm5---asm-)
- [D3D11 depth bias](https://learn.microsoft.com/en-us/windows/win32/direct3d11/d3d10-graphics-programming-guide-output-merger-stage-depth-bias) and [Metal depth bias](https://developer.apple.com/documentation/metal/mtlrendercommandencoder/setdepthbias(_:slopescale:clamp:))
- [D3D11 command list execution](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-executecommandlist), [query types](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/ne-d3d11-d3d11_query) and [predication](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/nf-d3d11-id3d11devicecontext-setpredication)
- [D3D11.1 interface layouts](https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/um/d3d11_1.h) and [Metal feature set tables](https://developer.apple.com/metal/Metal-Feature-Set-Tables.pdf)
- [DXGI flip-model programming guidance](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-flip-model) and [DXGI 1.4 improvements](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/dxgi-1-4-improvements)

The implementation and fixtures were authored from public specifications
and Xenora's original internal DXBC/Metal interfaces. No third-party emulator
source or restricted console material was imported.
