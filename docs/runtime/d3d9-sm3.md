# Guest Direct3D 9 and Shader Model 3 on Metal

Issue #2982 adds a public desktop Direct3D 9 (D3D9) research profile to
the synthetic Windows guest runtime. It includes the Direct3D 9Ex
interfaces, Shader Model (SM) 1–3 bytecode, fixed-function vertex and
texture processing, resource and state lifetimes, native Metal drawing,
and a software DXVA2 device manager. All guest executables and shaders in
the tests are original synthetic inputs. The host executes natively on
ARM64 macOS.

## Shader bytecode and the fixed-function pipeline

The dependency-free safe-Rust `xenora-d3d9` crate admits bounded SM2 and
SM3 shader instructions and the original SM1 arithmetic subset. The
decoder checks version and instruction tokens, operand counts, register
types and numbers, swizzles, masks, destination shifts, modifiers,
declarations, comments, recursive constant-table (CTAB) type and member
records, numeric default spans and structured control flow. CTAB metadata
does not implicitly initialize shader constants. The guest shader-creation path uses grammar-aware prefix
decoding, so literal values and comments containing the END token do not
truncate valid shaders. A shader contains at most 65,536 DWORDs and 4,096
instructions. Invalid encodings, incompatible stage/model operands,
unsupported opcodes and invalid control-flow nesting fail explicitly.

The interpreter evaluates arithmetic, comparisons, vector operations,
integer and Boolean constants, bounded structured IF/REP/LOOP and BREAK,
relative constant and input reads in the admitted vertex/pixel models,
2-by-2 pixel quad derivatives, texture sampling including explicit
LOD and gradient operations, and shader discard. Pixel outputs identify up
to four color targets and an admitted depth output. Pixel predication
requires a replicated predicate component. SM2.0 baseline and the
explicit 2.1 extended profile are validated separately. Pixel color
and depth outputs must be unconditional in the admitted profile. Relative destinations, calls
and labels, SM1 legacy texture instructions, coissue, unsupported
partial-precision forms, divergent implicit derivatives, volume textures
and shader models outside this profile fail explicitly. Loop counts and
the per-quad instruction budget are bounded, and runtime invalid
relative addresses are refused by concrete CPU preflight.

The fixed-function path lowers Flexible Vertex Format (FVF) XYZ or XYZRHW
positions, normals, diffuse and specular colors and up to four texture
coordinate sets into the same instruction representation. Row-vector
world, view and projection transforms, material values, directional and
point lights, normal normalization, the admitted material-source defaults
and linear fog are translated. Four texture stages admit DISABLE,
SELECTARG1/2, MODULATE, MODULATE2X, ADD, SUBTRACT and DOTPRODUCT3,
with texture, diffuse, current and texture-factor arguments. Specular
lighting admits the documented infinite-viewer subset. Other material
source choices, spot lights and non-linear fog are outside this profile.

Public specifications include Microsoft's
[shader code format](https://learn.microsoft.com/en-us/windows-hardware/drivers/display/shader-code-format),
[shader instruction reference](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx9-graphics-reference-asm),
[relative addressing](https://learn.microsoft.com/en-us/windows/win32/direct3dhlsl/dx9-graphics-reference-asm-ps-registers-relative-addressing),
[fixed-function pipeline](https://learn.microsoft.com/en-us/windows/win32/direct3d9/fixed-function-pipeline)
and [FVF](https://learn.microsoft.com/en-us/windows/win32/direct3d9/d3dfvf).

## CPU reference and native Metal

The CPU reference clips triangle lists, strips and fans, performs
perspective interpolation, evaluates helper lanes on 2-by-2 pixel quads,
and applies single-sample depth, clockwise/counterclockwise stencil,
alpha test, separate alpha blending, color masks, scissor, viewport,
culling and depth bias. It models logical RGBA8 UNORM, R32Float and
RGBA16Float color targets and D24S8 or D32Float depth targets. A draw may
contain up to 16,384 expanded vertices, 65,536 indices and four color
targets. A texture or framebuffer is bounded to 2,048 by 2,048 pixels.
Total raster work is separately bounded. Pixel values use explicit
format conversion and quantization. Point, linear, wrap, clamp and mirror
sampling, 2D mip chains and six-face cubemaps are supported. Vertex
and pixel shader sampling have separate four-slot and sixteen-slot
banks, including independent opaque-black null-texture semantics. Cube seams,
arbitrary non-finite arithmetic and precise Windows rounding behavior are
outside the verified profile.

The Metal module generates MSL from the validated shader instructions.
It receives independently validated raw stream bytes, offsets, strides,
attribute layouts, source index widths and instance divisors. Native
`MTLVertexDescriptor` attributes support FLOAT1–4, normalized D3DCOLOR
with BGRA channel ordering, UBYTE4, UBYTE4N, SHORT2N and SHORT4N.
The renderer uses native per-vertex and per-instance step functions and
indexed draws with the actual instance count. A separate CPU expansion of
the same raw inputs is required to match the decoded reference inputs.
Normalized geometry supplied directly by native unit tests uses the
bounded packed-input entry point.

2D and cubemap textures carry mip chains. DXT1–DXT5 blocks are decoded
with Xenora's existing block-codec functions before native upload.
Direct3D A8R8G8B8/X8R8G8B8, R32F and A16B16G16R16F storage is converted
to logical color components. Native attachments use the corresponding
Metal formats. Logical D24S8 uses a native Depth32Float_Stencil8 texture
and explicit D24 quantization before depth comparisons. This is a logical
representation of the Windows attachment, not a claim of a physical
native D24 format. The combined depth/stencil configuration requires
Apple GPU family 7 support, queried at runtime.

A concrete CPU reference draw validates dynamic addressing, loop limits,
input and attachment bounds before Metal encodes a draw. Native output
must match every reference color, depth and stencil value and occlusion
sample count before publication to guest resources. Native errors or
readback differences are returned explicitly. The loader stores a
diagnostic count of successful reference/native draws and presentations.
The guest presentation path uses `MetalGuestPresenter` texture readback
and the existing application frame capture. No Metal adapter is required
for the explicit software-reference test path.

Sources include [D3D9 rasterization rules](https://learn.microsoft.com/en-us/windows/win32/direct3d9/rasterization-rules),
[texture sampling](https://learn.microsoft.com/en-us/windows/win32/direct3d9/textures),
[vertex declarations](https://learn.microsoft.com/en-us/windows/win32/direct3d9/vertex-declaration)
and [Metal vertex descriptors](https://developer.apple.com/documentation/metal/mtlvertexdescriptor).

## Direct3D 9 and 9Ex guest COM

Seven typed `d3d9.dll` exports admit Direct3DCreate9 and Direct3DCreate9Ex
with SDK version 32, plus the bounded D3DPERF marker/event functions.
The runtime publishes the Win64 public COM identities and vtable order
for IDirect3D9/9Ex, IDirect3DDevice9/9Ex, surfaces, vertex and index
buffers, 2D and cube textures, vertex declarations, vertex and pixel
shaders, state blocks and queries. HRESULT methods outside the admitted
profile return explicit errors. Unsupported scalar/void methods stop
the guest because their ABI has no HRESULT result channel.

One synthetic desktop adapter enumerates five windowed display modes,
from 640 by 480 to 1920 by 1080, in X8R8G8B8 and A8R8G8B8. The guest
device reports the complete 304-byte D3DCAPS9 structure for the bounded
profile, SM3 vertex and pixel shader versions, four simultaneous color
targets and eight streams. Creation validates the synthetic USER32
window, compatible color/depth formats, dimensions, behavior flags and
single-sample presentation parameters. The device owns one implicit
back buffer and optional depth/stencil surface. Present and PresentEx
capture those pixels, and the native path presents and reads back a real
Metal texture. Fullscreen, additional swapchains, multisampling above
one, shared host handles, physical display timing and arbitrary
adapter/device types are outside the profile.

Device and resource identities are process-local, validated and
reference counted. A bound resource stays live while reachable from a
device or state block. The implementation retains retired identity
addresses to reject stale pointers, and collects unreachable cycles.
The lifetime cap is 4,096 identities, with a 128-MiB aggregate
resource-byte limit. Explicit DEFAULT resources and state blocks block a
non-Ex Reset while the guest retains a public reference. A failed Reset
leaves the device in the not-reset state, and a successful call replaces
implicit resources, clears returned windowed size/count/format fields
and restores defaults. ResetEx also clears returned windowed
back-buffer fields while retaining explicit resources and supported
pipeline state, including the viewport.

The admitted resource factories create vertex and index buffers,
declarations, vertex/pixel shaders, mipmapped 2D and cube textures,
render targets, depth/stencil and offscreen plain surfaces. DEFAULT,
MANAGED, SYSTEMMEM and SCRATCH are validated for the requested
resource type and usage. Ex refuses MANAGED. CPU-only resources cannot
be bound to the admitted hardware draw profile. Lock/Unlock and
LockRect/UnlockRect use private guest heap transfers with checked
offsets, row pitches and flags. Duplicate locks fail, readonly maps
do not publish writes, and DISCARD/NOOVERWRITE are restricted to the
admitted dynamic resources. UpdateSurface, UpdateTexture, GetRenderTargetData,
StretchRect and ColorFill perform checked copies and format conversions.

Render state includes the supported depth, alpha, blend, stencil, cull,
scissor, fog, lighting, bias and write-mask values. The admitted fill
mode is solid. Matrices, materials, lights, viewport/scissor, texture
stages, sampler states, stream frequencies and shader F/I/B constant
banks have checked setters and admitted getters. ALL, PIXELSTATE and
VERTEXSTATE blocks capture the documented overlapping state groups,
while Begin/EndStateBlock records selective changes that become live
on Apply. Capture updates the selected state. Render-target and depth
bindings are not part of these state snapshots. The draw calls admit
triangle list/strip/fan primitives through bound streams or UP inputs.
EVENT, OCCLUSION and TIMESTAMP queries use synchronous completion,
actual native visibility counts for native draws, and synthetic
monotonic session ticks for timestamps.

See Microsoft's
[IDirect3D9](https://learn.microsoft.com/en-us/windows/win32/api/d3d9/nn-d3d9-idirect3d9),
[IDirect3DDevice9](https://learn.microsoft.com/en-us/windows/win32/api/d3d9/nn-d3d9-idirect3ddevice9),
[IDirect3DDevice9Ex](https://learn.microsoft.com/en-us/windows/win32/api/d3d9/nn-d3d9-idirect3ddevice9ex),
[D3DCAPS9](https://learn.microsoft.com/en-us/windows/win32/api/d3d9caps/ns-d3d9caps-d3dcaps9),
[Reset](https://learn.microsoft.com/en-us/windows/win32/api/d3d9/nf-d3d9-idirect3ddevice9-reset)
and [state blocks](https://learn.microsoft.com/en-us/windows/win32/direct3d9/state-blocks-save-and-restore-state).

## DXVA2 software device manager

`DXVA2CreateDirect3DDeviceManager9` creates an independent process-local
manager and reset token. ResetDevice requires its exact token and a live
D3D9 device. OpenDeviceHandle creates a generation-specific handle,
TestDevice detects invalid or stale handles, and CloseDeviceHandle
invalidates a handle. LockDevice returns an AddRef'd device and exclusive
manager lock. UnlockDevice can retain the admitted pipeline state for
later lock restoration. A contended lock reports the explicit locked
status even when the caller requests blocking, because this synthetic
COM path has no cooperative lock waiter. The manager does not expose a
hardware video decoder or implement DXVA2 H.264 processing.

Source [IDirect3DDeviceManager9](https://learn.microsoft.com/en-us/windows/win32/api/dxva2api/nn-dxva2api-idirect3ddevicemanager9).

## Evidence and reproduction

Original independent shader fixtures live in `crates/d3d9/tests`.
`fixtures/pe/d3d9-scene/generate.py` assembles binary SM3 from public token
formats. The original freestanding Win64 witness is built with native
ARM64 Clang and LLD, and guest tests boot it through the standard import
registry. It independently checks 8-by-8 lit FVF texture passes and
state-block pixel identity, then indexed two-instance SM3 rendering,
relative addressing, REP, derivatives, an explicit DXT1 mip sample,
discard, two color targets, depth, stencil, occlusion, presentation,
reset and DXVA2 lifetime failures.

Local Class A evidence was recorded on Apple M1 Max, macOS 27.2.1,
with native ARM64 host executables. All 24 crate tests passed, including
40,000 deterministic shader-token mutations and every strict prefix of
the two generated shaders. All eight native Metal tests passed with API
and shader validation enabled. The guest GPU-enabled suite passed all
three tests with no skips. It ran the witness under both CPU engines at
scheduler quanta 1 and 64, including each combination with the native
backend. Each native run verified three successful reference/native
draws and two presented frames. Native tests separately cover mixed
color formats, four targets, depth and two-sided stencil, typed
instancing, cubemap/2D mips and independent shader sampler banks.
The separate CPU loader run passed both guest tests and all 173
selected runtime-services tests. The damaged-table inspection/binding
test was explicitly filtered out. The generated catalog has 1,641 typed
exports, including seven D3D9 and one DXVA2 exports classified as
partial. The live inventory has 420 internal COM dispatch registrations,
zero duplicate registrations and six preexisting structural findings.
Independent static reviews re-derived the public interface identifiers,
vtable order and shader/raster expectations. Independent runtime reruns
and maintainer acceptance remain pending. Windows, Xbox hardware,
protected content and commercial game execution remain unverified.

```sh
python3 crates/d3d9/tests/generate.py --check
fixtures/pe/d3d9-scene/build.sh --check
cargo test --locked -p xenora-d3d9
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-metal --features gpu-tests --test d3d9 -- --test-threads=1
cargo test --locked -p xenora-loader --test guest_d3d9_scene
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-loader --features gpu-tests --test guest_d3d9_scene -- --test-threads=1
```

The profile does not compile HLSL through D3DXCompileShader, execute
arbitrary legacy shader-model programs, provide full D3D9 raster
precision equivalence, or use Windows, Rosetta, OpenGL, Vulkan,
MoltenVK or a compatibility layer.
