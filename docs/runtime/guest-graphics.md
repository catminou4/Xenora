# Guest graphics command path

Xenora's guest runtime can execute x86-64 programs, load original PE32+
executables, and translate gfx1030 vertex and pixel stages to Metal. What it
could not do, until this interface, was let a *guest program* author graphics
work. The D3D12-style runtime in `crates/loader/src/graphics.rs` offered
devices, command queues, allocators, command lists, resources, descriptor
heaps, root signatures, shader resource views, samplers, index buffers and
draws, but only as a Rust API that the guest could not reach.

The earlier prototype, `xenora_fixture.dll!SubmitGuestDraw`, did not close
that gap. It created its own device, queue, allocator and command list, read
one hardcoded 48-byte vertex buffer from a guest address, issued one
three-vertex draw with a caller-supplied clear colour, and returned a pixel
*count*. The guest could not create its own resources, bind its own index
buffer or render target, read a framebuffer back, or keep a device across
calls. A feature that exists inside the Metal backend but cannot be reached
from guest execution is not guest compatibility.

This document specifies the interface that closes it.

Guest programs can also use the [bounded guest DXGI swapchain subset](dxgi-swapchain.md) to obtain a live render-target surface alias and explicitly present the current back-buffer.

## Module and calling convention

The guest graphics path is exported from `xenora_graphics.dll`. It is a
separate module from `xenora_fixture.dll` so that the prototype services and
their existing fixtures keep working unchanged.

Every export uses the Win64 calling convention and returns an `HRESULT`
(`i32`) in `RAX`. `S_OK` is `0`. Failure codes are the usual Win32 values
mapped into `HRESULT` form, so `E_INVALIDARG` is `0x80070057` and `E_FAIL` is
`0x80004005`.

Guest object handles are opaque `u64` values. They are generation-checked, so a
handle of a destroyed object never resolves to a new object that reuses its
slot. Zero is not a valid handle. The guest passes a handle back exactly as it
received it; a handle is never a host pointer.

Creation exports that return an object handle require a non-null pointer to
eight writable guest bytes. They return `E_INVALIDARG` for an invalid output
before creating the object.

| Export | Arguments (Win64 order) | Effect |
| --- | --- | --- |
| `XenoraCreateDevice` | `ppDevice` | Creates a device and writes its handle to `*ppDevice`. |
| `XenoraCreateCommandQueue` | `device`, `listType`, `ppQueue` | Creates a command queue. `listType` must be `0` (direct). |
| `XenoraCreateFence` | `device`, `initialValue`, `ppFence` | Creates a device-owned timeline fence at a `u64` value and writes its handle to `*ppFence`. |
| `XenoraQueueSignal` | `queue`, `fence`, `value` | Signals the fence after earlier work and waits on that queue. |
| `XenoraQueueWait` | `queue`, `fence`, `value` | Records a dependency for the next execute or signal on the queue. |
| `XenoraGetFenceCompletedValue` | `fence`, `pValue` | Writes the completed `u64` value to eight writable guest bytes at `pValue`. |
| `XenoraDestroyFence` | `fence` | Destroys a fence once all applicable queue waits have been consumed. |
| `XenoraCreateCommandAllocator` | `device`, `listType`, `ppAllocator` | Creates a command allocator. `listType` must be `0`. |
| `XenoraCreateCommandList` | `device`, `allocator`, `listType`, `ppList` | Creates a recording command list. `listType` must be `0`. |
| `XenoraResetCommandList` | `list`, `allocator` | Resets a list onto an allocator of the same device and type, clears its commands and reopens recording. |
| `XenoraResetCommandAllocator` | `allocator` | Marks an allocator reusable once every list that uses it is closed and no failed submission is in flight. |
| `XenoraCreateBuffer` | `device`, `guestAddr`, `byteLength`, `ppResource` | Creates a buffer whose contents are the `byteLength` guest bytes at `guestAddr`. |
| `XenoraCreateRenderTarget` | `device`, `width`, `height`, `ppResource` | Creates an `R8G8B8A8_UNORM` two-dimensional render target. |
| `XenoraCreateDepthStencil` | `device`, `width`, `height`, `ppResource` | Creates a `D32_FLOAT` depth resource with each dimension in `1..=512`. This legacy creation call has no stencil plane. |
| `XenoraCreateTexture2D` | `device`, `width`, `height`, `format`, `guestAddr`, `ppResource` | Creates a single-level 2D texture from tightly packed `R8G8B8A8_UNORM` texels (28) or `BC1_UNORM` blocks (71) at `guestAddr`. `guestAddr` may be `0` for a texture with no guest backing. |
| `XenoraCreateTexture2DFromDesc` | `device`, `guestDesc`, `ppResource` | Creates a 2D texture with one to eight mip levels from an 8-byte aligned, 64-byte guest block: the Win64 `D3D12_RESOURCE_DESC` (56 bytes) followed by Xenora's extension, the `u64` guest address of the tightly packed mip chain, level 0 first (`0` for none). See [Mip chains](#mip-chains). |
| `XenoraSetVertexBuffer` | `list`, `slot`, `resource`, `offset`, `stride` | Binds slot 0 (per vertex). Translated indexed draws additionally accept slot 1 (per instance) with a 16–4096-byte stride. Slot 1 can be unbound with zero resource, offset and stride. |
| `XenoraSetTranslatedInputLayout` | `list`, `positionOffset`, `attributeOffset`, `instanceAttributeOffset`, `stepRate` | Declares the three float4 element offsets. The slot-zero elements must not overlap; offsets are 4-byte aligned and step rate must be 1. |
| `XenoraSetIndexBuffer` | `list`, `resource`, `offset`, `dxgiFormat` | Binds an index buffer. `dxgiFormat` is `57` (`R16_UINT`) or `42` (`R32_UINT`). |
| `XenoraSetRenderTarget` | `list`, `resource`, `clearColor` | Binds the colour target and the clear colour. `resource` may be `0` for no target. `clearColor` is packed `R | G<<8 | B<<16 | A<<24`. |
| `XenoraSetViewport` | `list`, `width`, `height` | Sets the viewport. Both dimensions must be in `1..=4096`. |
| `XenoraDraw` | `list`, `vertexCount`, `instanceCount`, `startVertex` | Records a non-indexed draw. |
| `XenoraDrawIndexed` | `list`, `indexCount`, `instanceCount`, `startIndexBase` | Records an indexed draw. `startIndexBase` packs `startIndex` in the low 32 bits and a sign-extended 16-bit `baseVertex` in the high 32 bits. |
| `XenoraDrawIndexedInstanced` | `list`, `indexCount`, `instanceCount`, `startIndex`, `baseVertex`, `startInstance` | Records an indexed draw with a signed 32-bit base vertex and absolute start instance. |
| `XenoraCreateCommandSignature` | `device`, `byteStride`, `argumentType`, `outSignature` | Creates a device-owned signature for one `DRAW_INDEXED` argument (type 1, stride 20 bytes). |
| `XenoraExecuteIndirect` | `list`, `signature`, `maxCount`, `argumentBuffer`, `argumentOffset`, `countBuffer`, `countOffset` | Records a translated indexed batch; reads a bounded argument span and optional count at execution. |
| `XenoraDestroyCommandSignature` | `signature` | Releases a live signature when no recorded list references it. |
| `XenoraResourceBarrier` | `list`, `resource`, `before`, `after` | Records a state transition. The previous state, including COMMON, must match at execution. |
| `XenoraCloseCommandList` | `list` | Ends recording so the list can be executed. |
| `XenoraExecuteCommandLists` | `queue`, `list` | Executes a closed list. The rendered pixels are written into the bound render target. |
| `XenoraReadbackResource` | `resource`, `guestAddr`, `byteLength` | Copies exactly `byteLength` bytes from the start of a resource into guest memory at `guestAddr`. A zero length, a length beyond the resource, or an unwritable output span returns `E_INVALIDARG` without writing bytes. |
| `XenoraGetLastFrameInfo` | `ppInfo` | Writes four `u32`s: backend, width, height, draw count. |
| `XenoraCreateDescriptorHeap` | `device`, `heapType`, `numDescriptors`, `ppHeap` | Creates a descriptor heap. `heapType` is `0` (`CBV_SRV_UAV`) or `1` (`SAMPLER`). |
| `XenoraCopyDescriptors` | `dstHeap`, `dstSlot`, `srcHeap`, `srcSlot`, `count` | Copies `count` descriptors between heaps of the same type and device. Zero is a successful no-op; an out-of-range slot or mismatched heap returns `E_INVALIDARG` and writes nothing. |
| `XenoraCopyDescriptorsSimple` | `heap`, `dstSlot`, `srcSlot`, `count` | Copies `count` descriptors within one heap. Overlapping ranges are allowed and read the source snapshot. |
| `XenoraGetDescriptorHandleIncrementSize` | `heapType`, `pIncrement` | Writes the 32-byte increment for heap type `0` or `1` to four writable guest bytes. Other heap types return `E_INVALIDARG`. |
| `XenoraCreateShaderResourceView` | `device`, `heap`, `slot`, `resource`, `format` | Writes a shader resource view over `resource` into the heap slot. The format must equal the resource's. |
| `XenoraCreateShaderResourceViewFromDesc` | `device`, `heap`, `slot`, `resource`, `guestViewDesc` | Writes a 2D, 2D-array or cube view with an explicit mip and layer range from an 8-byte aligned, 40-byte guest `D3D12_SHADER_RESOURCE_VIEW_DESC`. |
| `XenoraCreateSampler` | `device`, `heap`, `slot`, `filter`, `addressU`, `addressV`, `addressW` | Writes a sampler into the heap slot. The filter must be `0` (point). U and V each accept clamp (`1` or `3`), mirror (`2`), or mirror-once (`5`); W must be clamp. |
| `XenoraCreateSamplerFromDesc` | `device`, `heap`, `slot`, `guestDesc` | Reads one aligned 52-byte `D3D12_SAMPLER_DESC` from guest memory. Unlike the legacy call, U/V value `1` means wrap; border (`4`) uses the supplied colour. |
| `XenoraCreateRootSignature` | `device`, `srvParameter`, `samplerParameter`, `ppRootSignature` | Creates a root signature with exactly two pixel-stage descriptor tables: one for the shader resource view at root parameter index `srvParameter` and one for the sampler at `samplerParameter`. The two indices must differ. |
| `XenoraCreateRootSignatureRts0` | `device`, `payloadAddress`, `payloadBytes`, `ppRootSignature` | Creates a root signature by decoding a standalone RTS0 payload from guest memory. The payload address must be 4-byte aligned and the length must be a nonzero whole-DWORD length of at most 64 KiB. The runtime requires unambiguous pixel-visible `t0` and `s0` bindings in register space 0; translated shaders may additionally use `t1`–`t3` and `s1`–`s3`. Descriptor tables may use bounded multi-descriptor SRV or sampler ranges, explicit offsets or `APPEND`, and unused tables for other stages; every range must fit the 64-descriptor heap bound. Root constants, root descriptors other than one direct vertex-or-all-visible b0 CBV, CBV/UAV ranges, static samplers, nonzero root flags and descriptor-range flags are rejected rather than ignored. |
| `XenoraSetDescriptorHeaps` | `list`, `srvHeap`, `samplerHeap` | Binds at most one heap of each type. A heap of `0` means no heap of that type. |
| `XenoraSetGraphicsRootSignature` | `list`, `rootSignature` | Binds the root signature. |
| `XenoraSetGraphicsRootDescriptorTable` | `list`, `rootParameterIndex`, `heap`, `slot` | Binds the descriptor table for one root parameter. |
| `XenoraCreateGraphicsPipelineState` | `device`, `rootSignature`, `vsAddress`, `vsBytes`, `psAddress`, `psBytes`, `ppPipeline` | Compiles the bounded gfx1030 vertex/pixel pair with `xenora-shader` at creation time and writes a pipeline handle. Each shader image is a nonzero whole-DWORD guest span of 4 through 1,024 bytes. Shader verification or compilation failure returns `E_INVALIDARG`; nothing is deferred silently to draw time. |
| `XenoraSetPipelineState` | `list`, `pipeline` | Binds a translated graphics pipeline. |
| `XenoraSetGraphicsRootConstantBufferView` | `list`, `rootParameterIndex`, `address` | Binds a direct root `b0` constant buffer view. The address must be nonzero and 256-byte aligned. Execution reads only the byte extent proven by shader compilation, rounded to a 256-byte binding and bounded by 4 KiB. |
| `XenoraSetDepthStencilTarget` | `list`, `resource` | Binds a `D32_FLOAT` depth target; `0` unbinds it. |
| `XenoraClearDepthStencilView` | `list`, `resource`, `depthBits` | Clears depth to the `f32` bit pattern in `depthBits`; the value must be in `0..=1`. Stencil clearing is unsupported. |
| `XenoraSetDepthStencilState` | `list`, `test`, `write` | Selects depth testing (`Less` when enabled, otherwise `Always`) and depth writes for translated draws. |
| `XenoraCreateTranslatedDepthStencil` | `device`, `width`, `height`, `ppResource` | Creates a combined D32_FLOAT/S8 resource with dimensions in `1..=512`. |
| `XenoraCreateTranslatedPipelineState` | `device`, `rootSignature`, `vsAddress`, `vsBytes`, `psAddress`, `psBytes`, `configAddress`, `ppPipeline` | Compiles the shader pair as above with the [translated pipeline configuration](#translated-attachment-abi). |
| `XenoraCreateTranslatedPipelineStateEx` | Same arguments as `XenoraCreateTranslatedPipelineState` | Reads the extended 208-byte rasterizer configuration. See [Multipass translated graphics](#multipass-translated-graphics). |
| `XenoraSetTranslatedRenderTargets` | `list`, `bindingsAddress`, `count` | Binds zero to four contiguous color targets with per-target load or clear actions. |
| `XenoraSetTranslatedDepthStencil` | `list`, `resource`, `clearFlags`, `depthBits`, `stencil` | Binds depth and stencil with independent clear flags: bit 0 clears depth and bit 1 clears stencil. Zero flags load the existing contents; zero resource unbinds the target. |
| `XenoraSetTranslatedStencilReference` | `list`, `reference` | Sets the shared front/back stencil reference in `0..=255`. |
| `XenoraSetTranslatedConstantBuffer` | `list`, `stage`, `slot`, `address`, `byteLength` | Binds a constant buffer at `b0`–`b3` for vertex stage (0) or pixel stage (1). |
| `XenoraSetScissorRect` | `list`, `left`, `top`, `right`, `bottom` | Sets the half-open scissor rectangle in integer pixel coordinates. |
| `XenoraDestroyResource` | `resource` | Destroys a resource. |
| `XenoraReserveGpuAddress` | `device`, `base`, `size` | Reserves a nonzero, 4-byte-aligned, non-overlapping guest GPU virtual address range. |
| `XenoraMapGpuAddress` | `device`, `base`, `size`, `resource`, `offset` | Maps a resource range into an exact reservation. The mapped range must stay inside the resource and `offset` must be 4-byte aligned. |
| `XenoraUnmapGpuAddress` | `device`, `base` | Removes the resource from a reservation without releasing the range. |
| `XenoraReleaseGpuAddress` | `device`, `base` | Releases an unmapped reservation. A mapped reservation returns `E_ACCESSDENIED`. |
| `XenoraTranslateGpuAddress` | `device`, `address`, `length`, `pResource`, `pOffset` | Translates a range inside one mapped reservation to a resource handle and byte offset. The whole range must stay inside the reservation. |
| `XenoraDestroyDescriptorHeap` | `heap` | Destroys a heap no live command list binds. Its slots are cleared, releasing the shader resource views that held textures. |
| `XenoraDestroyRootSignature` | `rootSignature` | Destroys a root signature no live command list binds. |
| `XenoraDestroyResource` | `resource` | Destroys a resource no live list, descriptor slot, mapping or in-flight submission references. |
| `XenoraDestroyCommandList` | `list` | Destroys a command list. |
| `XenoraDestroyCommandAllocator` | `allocator` | Destroys a command allocator. |
| `XenoraDestroyCommandQueue` | `queue` | Destroys a command queue. |
| `XenoraDestroyDevice` | `device` | Destroys a device. |

`XenoraGetLastFrameInfo` reports the backend that produced the last frame:
`0` for the deterministic software reference rasteriser and `1` for native
Metal. A guest that reports the wrong backend has not run on the GPU, and the
integration test checks this value rather than assuming it.

## Timeline fences

The queue and fence must belong to the same device. `XenoraQueueWait` records
the dependency and returns immediately. The next execute or signal applies it.
If its producer has yet to submit a sufficient signal, that operation returns
`HRESULT_FROM_WIN32(ERROR_TIMEOUT)` (`0x800705B4`). The queue retains the wait so
the guest can submit the producer signal and retry. Signals can repeat their
current value or increase it. Decreasing signals and `UINT64_MAX` are invalid.
The runtime allows 16 live fences and eight distinct pending fences per queue.

A native graphics context uses its configured Metal shared-event factory. The
software reference applies the same ordering with an in-memory timeline.
A device with a live fence, or a fence with a pending queue wait, cannot be
destroyed. Those refusals return `E_ACCESSDENIED`.

## Resource lifetime

Destruction is ordered, and the order is enforced rather than assumed. The
runtime distinguishes three kinds of reference: a recorded reference in a
recording or closed command list, a descriptor reference from a shader resource
view in a heap, and a mapping reference from a guest GPU virtual address range.
A resource may be destroyed only when all three are gone.

- A device cannot be destroyed while a queue, allocator, command list,
  resource, descriptor heap, root signature, fence or GPU address reservation
  created on it is still alive.
- A command allocator cannot be destroyed while a command list created from it
  is still alive. `XenoraResetCommandAllocator` refuses while any such list is
  recording or a failed submission has not been retired.
- A command list cannot be destroyed while it is still recording or while its
  failed submission awaits a reset. Close it first.
- A resource cannot be destroyed while any live command list, recording or
  closed, names it; while a descriptor heap slot views it; while it is mapped
  into a GPU address range; or while a failed submission still attributes it to
  a queue. Reset the list or destroy the heap to release those holds.
- A descriptor heap cannot be destroyed while a live command list binds it.
  Destroying the heap clears its slots, so the shader resource views stop
  holding their textures.
- A root signature cannot be destroyed while a live command list binds it.
- A command queue cannot be destroyed while a command list it submitted is
  still alive or a submission has not retired.

Each refusal is an explicit error, not a silent success and not a
use-after-free.

A failed submission is not retried implicitly. The synchronous executor
retires in-flight ownership only when `XenoraExecuteCommandLists` returns
success; after a validation or backend failure the list must be reset before it
can run again, and its resources stay in flight until then. This counter is not
a GPU-fence completion signal. Fence waits that fail before submission starts,
such as an unsatisfied `XenoraQueueWait`, remain retryable and do not poison the
list.

## Descriptor tables

Each shader-visible heap carries a monotonic revision that advances when a slot
is written or copied. A bound table records the revision it was recorded
against. At execution the draw reads the live slot, so a descriptor rewritten
or copied after recording is the one the draw observes; no host binding from an
earlier revision is reused. A zero-length copy succeeds without advancing the
revision.

`XenoraCopyDescriptors` requires heaps of the same type and device and a
destination and source range that fit. `XenoraCopyDescriptorsSimple` allows an
overlapping range because the source is snapshotted before the destination is
written.

## Guest GPU virtual addresses

The address model is caller-chosen and neutral. It makes no claim about the
Xbox GPU page-table layout, mapping granularity or physical placement. A
reservation is a nonzero, 4-byte-aligned range that does not overlap another
live reservation. Mapping requires an exact reservation and a 4-byte-aligned
resource offset. Translation returns a resource handle and byte offset and
never a host pointer. `XenoraTranslateGpuAddress` requires the whole requested
range to lie inside one mapped reservation.

## Vertex layout

A vertex record is `stride` bytes. A flat draw is a triangle list: it starts at
the start vertex, reads a `float4` position per vertex at the bound stride and
draws every complete triangle, so a flat guest may bind 16-byte records. A
textured draw reads a `float4` texture coordinate after each position and
therefore needs a stride of at least 32 bytes.

## Textured draws

A guest that wants a sampled texture binds it in the usual order:

1. Create the texture with `XenoraCreateTexture2D` (one level) or
   `XenoraCreateTexture2DFromDesc` (a [mip chain](#mip-chains)), pointing at
   guest memory that holds its pixels.
2. Create a `CBV_SRV_UAV` descriptor heap and a `SAMPLER` descriptor heap.
3. Create a shader resource view over the texture in a slot of the first heap,
   and a sampler in a slot of the second.
4. Create a root signature whose descriptor tables can resolve the view at
   `t0` and the sampler at `s0`; the legacy positional helper creates exactly
   those two tables, while RTS0 may add bounded ranges and unused tables.
5. Record `XenoraSetDescriptorHeaps`, `XenoraSetGraphicsRootSignature` and one
   `XenoraSetGraphicsRootDescriptorTable` per root parameter, then the
   viewport, the render target, the vertex buffer and the draw.

The service computes the CPU and GPU descriptor handles for a heap slot
internally, so a guest never performs descriptor handle arithmetic and never
sees a host pointer. A slot beyond the heap's descriptor count is refused.

## Mip chains

`XenoraCreateTexture2DFromDesc` reads the public Win64 resource description.
Xenora accepts dimension `TEXTURE2D`, alignment `0` or 65536, 1–16 array slices,
one sample, unknown layout, no flags, the formats in the multipass section,
at most 512 by 512 texels, and `MipLevels` from 1 to the full
chain of the size (never more than 8). `MipLevels` 0, which asks Direct3D 12 for
the full chain, is refused. Compressed base dimensions must be multiples of
four; smaller levels use rounded 4×4 blocks, including a single block for 2×2
and 1×1. BC1 and BC4 blocks occupy eight bytes; other supported BC blocks
occupy sixteen. Levels are packed one after another without padding within
each array layer.

`XenoraCreateShaderResourceViewFromDesc` accepts the view dimension
`TEXTURE2D`, `TEXTURE2DARRAY` or `TEXTURECUBE`, the default four-component
mapping (`0x1688`), plane slice 0 where applicable, a `ResourceMinLODClamp`
of 0, the resource's own format or the R32_FLOAT depth-plane view, and a range that starts at
`MostDetailedMip` inside the resource and covers a positive number of levels, or
`0xFFFFFFFF` for the rest. An authored textured draw samples the view's most
detailed mip. A translated draw sees the entire selected mip range with the
most detailed level as its logical mip zero.


## Translated pipelines, constant buffers and depth

The legacy translated pipeline ABI executes complete indexed triangle-list draws
using RDNA2 shaders translated by `xenora-shader`, rather than the fixed
three-position shader used by the legacy guest path. The root signature still
needs the pixel-visible `t0` SRV and `s0` sampler tables; it may additionally
contain one direct root CBV descriptor for `b0`, whose visibility is vertex or
all. The pipeline creation call compiles and verifies both shader binaries
immediately. The legacy root-binding path provides one shared vertex/pixel `b0` binding;
additional stage-slot bindings are described below. A missing required CBV,
a misaligned CBV address, an unsupported texture or sampler, or a mismatched
depth target causes an explicit error.

The default slot-zero layout is a `float4` position followed by a `float4`
attribute, with a stride of at least 32 bytes. The translated input layout
can select different offsets within the record and a second per-instance
stream, described below. The draw executes as one
indexed scene in API order, preserving depth ordering across triangles. The
validated scene uses the RDNA2 `x9-mvp-vs` and `x9-sample-ps` fixtures, a
256-byte matrix constant buffer whose first 64 bytes are read through scalar
constant-cache loads, a 2×2 RGBA8 texture, a 512×512 RGBA8 target and a
512×512 `D32_FLOAT` depth attachment. The software-reference integration test
checks every one of the 262,144 color texels and 262,144 depth words against
independently derived analytic values. The reference and extended Metal
backends preserve attachment contents across successive translated indexed draws in a command list. The original
Rust Metal callback accepts only one cleared draw and explicitly rejects
requests beyond that contract. Stencil requires the extended pipeline ABI.

## Translated attachment ABI

The extended guest pipeline is a synthetic Xenora ABI using a bounded shader
contract and public D3D12 enumeration values. It accepts one to four contiguous
RGBA8 pixel color exports, optional depth export, per-target blend state and
channel write masks, D32_FLOAT depth comparison and writes, S8 stencil state,
scissor, and independent vertex and pixel stage constant buffers. Existing
single-target entry points remain available.

The `XenoraCreateTranslatedPipelineState` configuration is 192 bytes, aligned
to four bytes, containing 48 little-endian unsigned 32-bit words. Shader spans
are 4–1024 bytes in whole DWORDs, as in the legacy creation call. The number of
color targets must match the compiled shader's color export count.

| Word index | Field |
| --- | --- |
| 0 | Color target count (1–4) |
| 1 | Depth comparison |
| 2 | Depth write enable |
| 3 | Stencil enable |
| 4–5 | Stencil read mask, write mask (each 0–255) |
| 6 | Front counter-clockwise winding (boolean) |
| 7 | Reserved, zero |
| 8–39 | Four consecutive eight-word color records, one for each target |
| 40–43 | Front stencil face |
| 44–47 | Back stencil face |

A color record contains the write mask (R=1, G=2, B=4, A=8; any combination
0–15), blend enable, source RGB factor, destination RGB factor, RGB operation,
source alpha factor, destination alpha factor and alpha operation, in that
order. Unused color records must contain all zeroes. Disabled blend records
must have zeroes in all six factor and operation fields. A stencil face record
contains comparison, stencil-failure operation, depth-failure operation and
pass operation. Disabled stencil requires zero masks and zero face records.
Boolean words must be either 0 or 1.

| Enumeration | Accepted values |
| --- | --- |
| Comparison | 1 Never, 2 Less, 3 Equal, 4 LessEqual, 5 Greater, 6 NotEqual, 7 GreaterEqual, 8 Always |
| Blend factor | 1 Zero, 2 One, 3 SourceColor, 4 OneMinusSourceColor, 5 SourceAlpha, 6 OneMinusSourceAlpha, 7 DestinationAlpha, 8 OneMinusDestinationAlpha, 9 DestinationColor, 10 OneMinusDestinationColor |
| Blend operation | 1 Add, 2 Subtract, 3 ReverseSubtract, 4 Min, 5 Max |
| Stencil operation | 1 Keep, 2 Zero, 3 Replace, 4 IncrementClamp, 5 DecrementClamp, 6 Invert, 7 IncrementWrap, 8 DecrementWrap |

Alpha blend factors exclude 3, 4, 9 and 10. Other enumeration values
are rejected. The descriptor uses Xenora's own 192-byte wire layout. Its values and alpha
factor restrictions follow the public D3D12
[blend factors](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_blend),
[blend operations](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_blend_op),
[render-target blend descriptor](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_render_target_blend_desc),
[comparison functions](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_comparison_func)
and [stencil operations](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ne-d3d12-d3d12_stencil_op).

`XenoraSetTranslatedRenderTargets` reads `count` records from an eight-byte
aligned address. Each record is 16 bytes, containing a resource handle (u64),
action (u32), and packed RGBA clear value (u32, with R in the low byte).
Action 0 loads the existing contents and requires a zero clear value.
Action 1 clears the target to the supplied color. Target handles must be
distinct and belong to the same device. All bound color targets and the
optional depth/stencil target must match the viewport dimensions.
Color targets must be in RENDER_TARGET state and depth targets in DEPTH_WRITE
state. The vertex buffer permits COMMON or a read-only state containing
VERTEX_AND_CONSTANT_BUFFER. The index buffer additionally permits INDEX_BUFFER
or the VERTEX_AND_CONSTANT_BUFFER state assigned by legacy guest buffer
creation. A sampled texture permits COMMON or a read-only state containing
PIXEL_SHADER_RESOURCE. Compatible combined read-only flags are accepted;
exclusive write states are rejected for draw inputs. The command queue and
resources must belong to the command list's device.

For `XenoraSetTranslatedDepthStencil`, the depth clear value is the bit
pattern of a finite float in [0,1] and the stencil clear is an unsigned byte.
Clear values for planes that are not cleared must be zero, and an unbind
requires zero flags and values. A depth-only resource can still be bound,
provided no stencil clear or enabled stencil test is requested. Enabled
depth writes, a depth comparison other than Always, stencil testing or shader
depth export require a depth attachment.

Readback of the RGBA8 targets uses tightly packed, row-major RGBA bytes as
before. For a combined D32_FLOAT/S8 resource with N = width × height pixels,
`XenoraReadbackResource` exposes 5N bytes: N little-endian IEEE 754 binary32
depth words followed by N stencil bytes in the same row-major order. There
is no interleaving or row padding. The legacy D32_FLOAT resource still exposes
4N depth bytes.

Constant buffer bindings use nonzero addresses aligned to 256 bytes and
lengths in 256-byte increments from 256 through 4096. For each shader-used
slot, execution checks the guest-declared span and the shader-required extent
rounded up to 256 bytes, then passes the required padded bytes to the backend.
Bindings are independent between stages; unused slots need no binding.
Changing the root signature invalidates stage-slot bindings. Changing the
pipeline alone retains them.
The extended stage-slot bindings are independent of the legacy root-CBV
descriptor layout. An extended pipeline may use the legacy root CBV for
vertex `b0` if no explicit vertex-slot binding exists. Pixel `b0` requires
its own stage-slot binding. The legacy pipeline retains its shared vertex
and pixel root-CBV behavior. Pixel texture sampling retains the existing `t0`/`s0` binding and extends it
with the translated sampling contract below.

The extended translated path records indexed triangle-list draws in API
order. Each successful draw consumes the current load/clear actions, and subsequent
draws retain the previous attachment contents unless a new binding requests
a clear. Pipeline state, attachments, stage constant bindings and scissor
can change between draws. Scissor bounds must lie inside the viewport;
negative or inverted rectangles are rejected. An empty scissor applies loads
and clears without covered pixels. Geometry uses the bounded float4 input layout; the software reference requires
clip W equal to one
and refuses covered pixel centers exactly on triangle edges. Each successful draw commits its own attachment readbacks.
After the entire command list succeeds, the last-frame record describes the
first color target of its last draw and the number of draws. A later draw
error leaves previously committed attachments intact and does not publish an
incomplete frame record. The host reference and native Metal
attachment operations are described in
[Graphics draw and blend contracts](../interfaces.md#graphics-draw-and-blend-contracts).
The original two-pass PE witness has passed under both the ARM64 DBT and
x86-64 interpreter on the software reference and native Metal on Apple M1
Max. Each execution matches exact known answers for four 4×3 RGBA8 targets
(192 bytes), twelve depth words (48 bytes), twelve stencil bytes and the frame
metadata, including its backend identifier (class A,
`CLAIM-GUEST-TRANSLATED-ATTACHMENTS`). Native host-level fixture evidence is
recorded separately. The combined guest suite passed all ten tests with
Metal API and shader validation enabled, including the legacy path, rejected
write-state geometry and cross-device queue checks. Independent project
acceptance and Xbox execution remain unverified.

Host Metal attachment tests run under API and shader validation also reported
zero process heap leaks at exit in the selected native workloads. The complete
PE test process reports allocations from GameInput v0 service-name registration
in both reference and native runs: 74 allocations (3,136 bytes) per registry
registration, with no reported leak stack attributed to the translated graphics
or Metal path in these runs. These heap observations do not establish the
lifetime of every GPU allocation or other guest service.

## Translated instancing, mip sampling and indexed indirect draws

The translated vertex ABI supplies slot-zero position in VGPRs `v0`–`v3`
and attributes in `v4`–`v7`. A shader that reads `v8`–`v11` requires the
slot-one float4 stream whose index is the absolute instance ID. VGPR `v12`
contains that ID as raw unsigned 32-bit bits, exposed through Metal's
`[[instance_id]]` and `baseInstance`. Each instance advances the stream by
one record. The vertex-stage MSL uses buffers 0/1, stage constants at 2–5,
and the optional instance stream at 6. Input offsets and all indexed and
instance fetches are checked against their resource length before drawing.
Per draw the bounds are 1,024 vertex records, 4,096 indices, 1,024 instances,
and 65,536 index-instance pairs. A bound instance stream is limited to the
first 1,024 records including the starting index. Zero instances and fewer
than three indices consume no translated attachment load/clear actions.

Translated pixel shaders can use four logical paired texture/sampler slots.
In the synthetic instruction-binding convention, a texture at slot N uses
resource selector `s[12*N:12*N+7]`, and its sampler uses
`s[12*N+8:12*N+11]`. These are logical, operation-specific selectors. Scalar constant-buffer
loads keep their separate descriptor convention.
The RTS0 table's register and descriptor offsets determine each required
binding. `t0` and `s0` are still mandatory root-signature entries for legacy
compatibility. A resource query uses its texture without requiring a sampler.
Mismatched pairs, missing descriptors, write-state inputs, target aliases and
cross-device resources fail explicitly.

`ImageSampleLz` and `ImageSampleL` use logical mip zero or the runtime explicit
LOD, respectively. `ImageSampleD` consumes the four explicit gradients in
RDNA2 operand order `(du/dx, dv/dx, du/dy, dv/dy, u, v)`. Xenora derives a
bounded scalar LOD using `log2(max(abs(gradient) * corresponding_extent))`
with a finite lower floor. This preserves the existing synthetic derivative
contract. It does not infer gradients from implicit screen derivatives or
claim the exact console hardware LOD algorithm. `ImageGather4` returns the
four channels of the base-view mip in Metal gather order (bottom-left,
bottom-right, top-right, top-left) using a dedicated level-zero sampler.
`ImageGetResinfo` reports the selected view-relative mip's width, height,
depth (one) and visible mip count, or zeros for a mip outside the view.

The translated path accepts all eight standard point/linear minification,
magnification and mip-filter combinations in the public D3D12 filter bits;
normalized U/V addressing supports wrap, mirror, clamp, border and
mirror-once. W remains clamp in the guest descriptor. Bias is finite in
`[-16, 15.99]`, and finite nonnegative minimum/maximum LOD must be ordered.
Bias is applied to explicit level selection before the sampler's clamps.
The three supported border colors are transparent black, opaque black and
opaque white. Comparison filters are described below. Anisotropic filters remain outside the model.
The authored legacy textured path continues to execute point samples from a
single selected mip and refuses advanced sampler state at draw time.
The native adapter uploads the selected RGBA8 or BC1 mip chain and binds
native Metal textures and samplers. Apple M1 Max's compressed BC1 sampling
was observed to produce [171,0,84] for a red/blue selector whose canonical
integer palette is [170,0,85]. To preserve exact guest-format texels, views
whose used selectors are representable extreme endpoints or transparent
black use native compressed textures. Other BC1 views explicitly decode
with `xenora_texture::decode_bc1` into packed RGBA8 mips, then upload them and
sample on native Metal. This is a deterministic representation choice made
before rendering. The independent CPU reference derives the BC1 palette
separately. The guest witness exercises both representations. Nonfinite coordinates,
explicit LOD and derivative inputs fail the reference draw. The translated
Metal fragment stage reports an atomic fault before sampling invalid inputs,
and the backend checks that flag before returning attachment bytes.

An indirect command signature names the single public 20-byte
`D3D12_DRAW_INDEXED_ARGUMENTS` record: index count, instance count, start index,
signed 32-bit base vertex, start instance. The command list admits at most 64
records, and 262,144 index-instance pairs per batch. Argument and optional
count offsets must be four-byte aligned, the entire maximum argument span
must fit the buffer, and both buffers must belong to the list device and be
in COMMON or a read-only state containing `INDIRECT_ARGUMENT` (0x200) at
execution. Each command snapshots its count once and the selected records
before drawing. A count greater than `maxCount` is an explicit Xenora refusal.
A null count buffer requires a zero count offset and executes exactly
`maxCount` records. A zero count is a no-op. Records execute in order without
individual guest draw calls. Native rendering and attachment readback remain
synchronous at the host boundary. No root argument changes, arbitrary command
signatures or GPU-native indirect command-buffer submission are modeled.
A failing batch restores all its target bytes to their pre-batch contents
and retains previous successful command-list work. A zero-only translated
submission leaves the last recorded presentation intact. Signatures and
argument/instance resources cannot be destroyed while recorded lists refer
to them.

The original 8×3 PE witness uses a 90-degree transform and translation in
`b0`/`b1`, padded vertex and instance layouts, a negative base vertex and
absolute start instance 1. It reads back four stages: a four-instance direct
draw, a two-record indirect batch selected by a live count buffer, an
explicit-gradient/gather/query draw, and an absolute-instance-ID draw.
The witness checks refused resource states, layouts, mip ranges, counts,
alignment, overflowing offsets, missing/out-of-range instance streams,
device and signature lifetime, zero-count behavior and failed-batch
attachment restoration. Reproduction uses the original gfx1030 fixtures and
native Clang/LLD cross-compilation:

```sh
fixtures/pe/build-guest-translated-instancing.sh --check
cargo test --locked -p xenora-shader -p xenora-ref
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-loader --features gpu-tests --test translated_guest_instancing -- --test-threads=1
```

Local validation on Apple M1 Max used Metal API and shader validation for the
PE and the four focused native tests. The PE's complete 1,696-byte report
matched the CPU reference with zero differing bytes after normalizing the
backend identifier, including the filtered attachment. A `leaks --atExit` run of those native
tests reported zero process heap leaks. Separate reference-only and
reference/native PE processes each reported 148 allocations (6,272 bytes),
all in the existing GameInput v0 service-name registration stacks. No reported
leak stack was attributed to the translated graphics or Metal path. These
observations cover the tested processes and do not establish every GPU
allocation's lifetime.

Reference triangle rasterization remains limited to clip W equal to one and excludes
pixel centers exactly on triangle edges. Sampling evidence covers the
original exact point/BC1 and filtered fixtures, with at most one UNORM8 LSB
only for permitted filtered color channels. General boundary precision,
implicit/quad-derived shader gradients, arbitrary D3D12/console shaders and
commercial game execution remain unverified.

## Multipass translated graphics

The extended synthetic ABI supports depth-only draws, comparison sampling,
vertex-stage explicit-level texture reads, layered views, R32_FLOAT targets
and configurable rasterization. RTS0 descriptor tables resolve up to four
logical texture/sampler bindings per stage independently through visibility.

`XenoraCreateTranslatedPipelineStateEx` reads a 208-byte configuration aligned
to four bytes. Words 0–47 retain the [attachment configuration](#translated-attachment-abi),
with zero color targets additionally permitted for a depth-only shader.

| Word | Field and accepted public D3D12 values |
| --- | --- |
| 48 | Cull mode: 1 none, 2 front, 3 back |
| 49 | Fill mode: 2 wireframe, 3 solid |
| 50 | Topology: 2 line list, 4 triangle list, 5 triangle strip |
| 51 | Primitive restart enable: 0 or 1 (triangle strips only) |

Word 6 controls front counter-clockwise winding. Indexed strips alternate
winding and restart with the index-width sentinel (`0xffff` or `0xffffffff`)
when enabled. The reference implements bounded geometry and coverage rules.
A terminal floating-point `V_CMPX` predicate before exports discards failed
fragments without changing color, depth or stencil. A terminal `EXP NULL`
with DONE and VM permits a fixed-function depth-only stage. General EXEC
control flow remains unsupported.

The texture descriptor accepts 1–16 array layers, up to eight mips and a
64 MiB packed resource bound, with each layer storing a complete mip chain.
The formats are RGBA8, BC1, BC2, BC3, BC4, BC5, BC7, R32_FLOAT and D32_FLOAT.
Compressed base dimensions must be divisible by four. BC2/3/4/5/7 are
decoded through the same block codecs exported by `xenora-texture` before
native upload. The existing pure BC1/2/3/4/5/7 decode algorithms are now in the
dependency-free `xenora-block-codec` crate. The texture crate retains its public
decoding API, and the independent graphics reference depends only on this leaf
codec instead of the texture layout/runtime crate. CPU and Metal share the BC
expansion for the new formats, so compressed-block correctness is checked by
separately authored known-answer vectors and the analytic PE report. R32_FLOAT attachment
readback preserves raw binary32 bits; blending is unsupported on R32_FLOAT targets. The SRV descriptor accepts public D3D12
view dimensions 4 (2D), 5 (2D array) and 9 (cube). Array views select consecutive
layers; cube views require six square faces. Both select a consecutive mip
range. D32_FLOAT can be exposed through an R32_FLOAT depth-plane view for
comparison sampling.

The gfx1030 image decoder uses DIM 1 for 2D, DIM 5 for 2D array and DIM 3 for
cube (DIM 4 is 1D array). Cube fixtures use a synthetic three-component
direction vector projected to a face by the reference and sampled by Metal.
AMD's physical cube convention uses projected coordinates and a face ID.
Array indices must be finite integral values within the selected view.
Explicit-level `IMAGE_SAMPLE_LZ` and `IMAGE_SAMPLE_L` are available in the
vertex stage. Pixel-stage `IMAGE_SAMPLE_C`, `IMAGE_SAMPLE_C_LZ` and
`IMAGE_SAMPLE_C_L` consume the reference value before the coordinates and
require `dmask:0x1`. The `C` form is bounded to one visible mip and matching
minification/magnification filters. The other comparison forms specify a
level. The sampler descriptor filter bit `0x80` enables comparison; the eight
D3D12 comparison functions apply with point or linear filtering. Reflection
and descriptor validation enforce matching dimensionality and comparison state.

A resource barrier can move a completed D32 depth target, RGBA8 color target
or R32_FLOAT color target into the read state required by the sampling stage
(`PIXEL_SHADER_RESOURCE`, `0x80`, or `NON_PIXEL_SHADER_RESOURCE`, `0x40`).
Sampling a write-state resource or aliasing a current writable target is an
explicit error. Completed contents remain in guest resource storage. The
native adapter retains bounded Metal surfaces for direct reuse across
synchronous submissions, checking current resource bytes and format before
reuse. Attachment load actions preserve previous contents. Failed draws do
not publish staged attachment results. General asynchronous synchronization
remains outside this contract.

The original 8×8 PE witness
[`guest-translated-shadow-multipass.c`](../../fixtures/pe/guest-translated-shadow-multipass.c)
records a depth-only shadow pass with front culling and discard, an instanced
triangle-strip scene with vertex height sampling, shadow comparison, BC7,
BC3 cube and array sampling, RGBA8/R32_FLOAT MRT and depth/stencil outputs,
and a line-list overlay that loads the previous color target. A final pass
samples the previous color and R32_FLOAT targets through stage-specific
barriers. The test checks the report against analytic expected bytes and
native surface reuse counters. Negative cases cover invalid compressed
extents, missing cube faces, array ranges, resource state, comparison sampler
mismatch and disabled/invalid primitive restart. The 1,856-byte report matched
exactly on both reference CPU engines and native Metal on Apple M1 Max with
API and shader validation. Native counters recorded three sampled surface
reuses and one attachment reuse. This local synthetic result is class A
(`CLAIM-GUEST-TRANSLATED-SHADOW-MULTIPASS-METAL`). Separate native tests
matched exact analytic RGBA8 values for depth-array slice and cube-face
comparison and all eight comparison functions with centered 2×2 PCF on the
same validated device.

```sh
fixtures/pe/build-guest-translated-shadow-multipass.sh --check
cargo test --locked -p xenora-loader --test translated_guest_shadow_multipass
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-loader --features gpu-tests --test translated_guest_shadow_multipass -- --test-threads=1
```

The shaders, resource ABI and PE are authored synthetic fixtures. Game
execution remains unsupported. Xbox hardware verification and independent
acceptance remain unestablished.

The public contracts are described in the [AMD RDNA 2 ISA guide](https://www.amd.com/content/dam/amd/en/documents/radeon-tech-docs/instruction-set-architectures/rdna2-shader-instruction-set-architecture.pdf),
[D3D12 shader resource view description](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_shader_resource_view_desc),
[D3D12 rasterizer description](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_rasterizer_desc),
[D3D12 indexed indirect arguments](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_draw_indexed_arguments),
[D3D12 sampler description](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_sampler_desc),
[Direct3D 11.3 functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm),
and [Metal shading language specification](https://developer.apple.com/metal/Metal-Shading-Language-Specification.pdf).

## The execution path

A guest draw now travels the whole way:

```
guest PE32+ executable
  -> loader maps, relocates, binds imports
  -> guest calls xenora_graphics.dll exports
  -> services drive the GraphicsContext
  -> graphics commands are recorded and validated
  -> the backend renders (software reference, or native Metal)
  -> Metal runs the translated gfx1030 vertex and pixel stages
  -> pixels are written into the bound render target resource
  -> XenoraReadbackResource copies them into guest memory
  -> the guest inspects them and exits with a status
```

The native path crosses backend closure boundaries, so
`crates/loader` stays free of a direct Metal dependency and the software
reference rasteriser remains the default on hosts without a GPU.

## Limits

- Primitive restart is available for the bounded translated triangle-strip path. Authored flat draws repeat the image of one instance
  for any positive count; authored textured and indexed draws accept one
  instance. Translated indexed draws support the bounded instance contract
  above. Trailing partial triangles are discarded.
- Authored vertex records contain a `float4` position plus a `float4`
  texture coordinate for textured draws. Translated layouts remain limited
  to three float4 elements across two slots.
- Render targets and textures are limited to 512 by 512 texels. The authored path uses RGBA8 targets and RGBA8/BC1 textures; the translated formats and dimensions are described above.
- The 2D point sampler supports clamp, mirror and mirror-once. Value `1` retains its legacy guest meaning of clamp, not wrap. The descriptor entry point additionally supports wrap and border on U/V; W remains clamp. The descriptor supports translated point/linear filtering and bounded LOD as described above, with anisotropy 1; translated comparison samplers use the comparison filter bit. Border colours are transparent black, opaque black and opaque white.
- Descriptor heaps, shader resource views, samplers and root signatures are
  reachable. Root signatures can be built either through the legacy positional
  helper or a validated standalone RTS0 payload. The authored path samples
  pixel-stage `t0` and `s0`; translated draws can use slots 0–3. RTS0 tables
  may contain bounded
  multi-descriptor SRV/sampler ranges, offsets and unused tables. One direct
  root CBV descriptor for vertex-or-all-visible `b0` is reachable by the
  translated pipeline path. Root constants, other root descriptors, CBV/UAV
  ranges, upload or readback heaps and render target views are outside this
  ABI. The extended translated path separately exposes stage-slot constant
  buffers and a combined D32_FLOAT/S8 attachment.
- Draw execution and readback are synchronous. Fences order work across guest
  queues.
- The `x86_64` guest architecture is decoded by Xenora; the guest is not an
  Xbox title and no console behaviour is established here.

## Reproducing

The original guest program is
[`tests/compat_fixtures/guest_graphics.c`](../../tests/compat_fixtures/guest_graphics.c).
Its build script is
[`tests/compat_fixtures/build-guest-graphics.sh`](../../tests/compat_fixtures/build-guest-graphics.sh),
which cross-compiles it to x86-64 PE32+ and checks that the tools it uses are
native ARM64. The integration test is
[`crates/loader/tests/guest_graphics_path.rs`](../../crates/loader/tests/guest_graphics_path.rs):

```sh
cargo test --locked -p xenora-loader --test guest_graphics_path -- --nocapture
```

The textured counterpart is
[`tests/compat_fixtures/guest_textured.c`](../../tests/compat_fixtures/guest_textured.c),
built by
[`tests/compat_fixtures/build-guest-textured.sh`](../../tests/compat_fixtures/build-guest-textured.sh)
and exercised by
[`crates/loader/tests/guest_textured_path.rs`](../../crates/loader/tests/guest_textured_path.rs):

```sh
cargo test --locked -p xenora-loader --test guest_textured_path -- --nocapture
```

`scripts/test-gpu.sh` runs the native Metal variants of the geometry and texture tests.

The two-queue fence workload is
[`fixtures/pe/guest-fence.c`](../../fixtures/pe/guest-fence.c). Rebuild or compare
the checked-in PE with `fixtures/pe/build-guest-fence.sh --check`. Run the software
reference test with `cargo test --locked -p xenora-loader --test guest_graphics_fences`.
Add `--features gpu-tests` for the native shared-event test on Apple Silicon.

The extended translated attachment witness is
[`fixtures/pe/guest-translated-mrt.c`](../../fixtures/pe/guest-translated-mrt.c).
Its two indexed draws change pipeline state, attachments, scissor and constant
buffers, then read back four color targets and both depth/stencil planes.
It also exercises invalid descriptor and binding calls and rejected draws
whose failures must preserve the successful frame and its attachments.
Rebuild or compare the freestanding PE with
`fixtures/pe/build-guest-translated-mrt.sh --check`. The CPU-engine reference
tests and opt-in native Metal tests are provided by:

```sh
cargo test --locked -p xenora-loader --test translated_guest_mrt
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-loader --features gpu-tests --test translated_guest_mrt -- --test-threads=1
```
