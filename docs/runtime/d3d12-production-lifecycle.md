<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# D3D12 production graphics lifecycle audit

This audit maps the twenty stages of the ordinary guest graphics lifecycle to
their actual implementations in the post-#3094 production architecture. It is
the integration reference for the production native execution convergence:
each stage names its owning module, the unsupported surface, the covering
tests and the interfaces that depend on it. Evidence scope everywhere is the
bounded original synthetic profiles; nothing here is Windows, Xbox or
commercial-title compatibility evidence.

## Execution model facts that shape every stage

- COM dispatch: `crates/loader/src/services/d3d12.rs` materializes guest COM
  objects with public IIDs and researched vtable ordering. Method calls arrive
  through compiled guest vtable jumps or the typed `services.txt` handlers.
- Synchronous completion: `ExecuteCommandLists` executes every closed list
  inline before returning. Native execution inside `xenora-metal` ends in
  `waitUntilCompleted`, so when the queue call returns, GPU work is complete
  and observed. There is no asynchronous GPU completion overlap; fences fire
  against already-completed work. This is correct ordering with no
  pipelining.
- Execution classification: every mesh render and compute dispatch commits
  exactly once as native execution, no-backend reference execution or
  backend-declined reference fallback (`ExecutionEvidence`). CPU execution is
  never reported as native GPU execution.
- Backend selection: production installs native backends when
  `--graphics-backend metal` is chosen; installation probes the device once
  into a `CapabilityProfile`. The deterministic CPU reference remains the
  validation backend everywhere the native profile does not reach.

## The twenty stages

### 1. Device initialization

`D3D12CreateDevice` (typed `services.txt` handler in `d3d12.rs`) validates the
feature-level band `0xb000..=0xc100`, the device/IUnknown IIDs and writes a
COM device object. `CheckFeatureSupport` and the versioned device interfaces
share the same underlying state. Unsupported: adapter enumeration semantics
beyond the single synthetic adapter, feature levels outside the band, most
feature-query structures. Covered by service tests and every PE32+ witness.

### 2. Queue creation

`CreateCommandQueue` validates the public queue description and materializes
one queue object per device. Unsupported: multiple concurrent queues with
independent GPU scheduling, priority bands beyond validation. Dependents:
`ExecuteCommandLists`, `Signal`, timestamp/calibration queries.

### 3. Command allocator creation

`CreateCommandAllocator` allocates recording state with `pending`/`in_use`
lifecycle flags. Reset rules are validated: an allocator cannot reset while a
list recording against it is open, and it becomes reusable only after
synchronous execution completes. Dependents: list creation and reset.

### 4. Command-list creation

`CreateCommandList`/`CreateCommandList1` bind an allocator and initial
pipeline state. Lists record commands into an in-memory command vector; no
native encoding happens at record time. Unsupported: simultaneous open lists
on one allocator. Dependents: every recording method.

### 5. Resource allocation

`CreateCommittedResource` on all heap types, plus placed/reserved restrictions
documented in `docs/runtime/d3d12-dxbc.md`. Resources are byte-backed guest
storage with GPU virtual addresses, barrier state validation and dimension
metadata. Unsupported: sparse/tiled resources, most multi-plane formats,
cross-adapter sharing. Dependents: every view, copy and draw.

### 6. Root-signature creation

`CreateRootSignature` parses RTS0 payloads through
`root_signature_codec`, preserving Shader Model 6.6 heap-directly-indexed
flags and rejecting invalid flag combinations. The versioned deserializer
round-trips the bounded 1.0/1.1 subset. Unsupported: root signature 1.2,
static samplers in the bounded mesh profile, the legacy unversioned
deserializer. Dependents: pipeline creation and all binding.

### 7. Descriptor creation

CBV/SRV/UAV/RTV/DSV creation writes descriptor-heap entries with format,
dimension and bound validation. Sampler heaps accept the bounded
nearest/clamp profile consumed by the native bindless path. Unsupported:
descriptor copying across heap types, most typeless/planar combinations.
Dependents: shader-visible heap binding and the native argument-buffer table
extraction in `native_mesh_heap_resources`.

### 8. Shader ingestion

DXIL bytecode arrives inside pipeline-state streams (`CreatePipelineState`)
or compute pipeline descriptions. The DXIL parser and validator in
`crates/dxil` reject malformed containers, bad digests, invalid opcodes and
structurally invalid mesh/amplification shapes; 39 deterministic fixtures in
`fixtures/dxil` pin the admitted surface (`generate.py --check`). DXBC SM5
bytecode follows the older `xenora-dxbc` path. Dependents: translation.

### 9. Shader translation

`xenora_dxil::msl` lowers admitted DXIL modules to Metal Shading Language:
`compile` for compute, `compile_mesh_pipeline` for object/mesh/fragment
triples and `compile_mesh_pipeline_bindless` for the SM 6.6 descriptor-heap
fragment profile with bounded texture/sampler table counts. Modules outside
the admitted profile fail lowering explicitly; the compute engine classifies
that as `MslLowering` and the workload degrades to the CPU reference with
evidence, never a silent no-op.

### 10. Native pipeline creation

`xenora-metal` builds render/compute pipelines lazily at execution time inside
the execution engine, behind the in-memory pipeline cache keyed by shader
identity, attachment layout and binding layout (`PipelineCacheStats` counts
hits). Compilation cost is therefore paid once per distinct pipeline per
process. Unsupported: guest-visible pipeline-cache control, pipeline-state
objects as reusable native objects across lists — a documented convergence
opportunity.

### 11. Resource binding

The recording surface tracks root constants, descriptor-table bindings and
direct views per list. At execution, the service reconstructs the binding
environment the CPU interpreter or native engine consumes: CBV/SRV/UAV words
for compute, initial render-target bytes and heap texture/sampler tables for
mesh. Unsupported: rooted mesh resources beyond the bounded heap profile.

### 12. Draw or dispatch recording

`DrawInstanced`/`DrawIndexedInstanced` (SM5 CPU path), `Dispatch`,
`DispatchMesh` and `ExecuteIndirect` record into the command vector with
strict validation. `ExecuteIndirect` expands bounded compute, mesh and
indexed-draw records CPU-side, including count buffers, complete 16-byte
indirect view payloads and the documented incrementing-constant reset.
Unsupported: instanced indexed draws in the bounded profile, GPU-side
indirect expansion.

### 13. Command-list closure

`Close` seals the command vector; `Reset` reopens against an allocator whose
previous execution completed. Execution of an unclosed list fails explicitly.

### 14. Queue submission

`ExecuteCommandLists` accepts 1..=64 closed lists, executes each inline in
submission order and marks allocators reusable only after execution. Ordering
across lists is therefore exact. Unsupported: overlapping execution, queue
wait operations on cross-queue fences.

### 15. Native command encoding

Inside the execution engine: mesh renders become Metal object/mesh/fragment
render passes with exact initial-image upload; bindless variants add a Metal
3 argument-buffer table built from the contiguous RGBA8 texture2D SRV heap
and the nearest/clamp sampler entries; compute dispatches become one-dimensional
Metal compute passes; RayQuery dispatches rebuild the bounded triangle
BLAS/TLAS from the service's current acceleration-structure state. Encoding
is honest: mesh indirect command buffers are never encoded on hardware
without family 9 — the capability probe reports `meshIndirect=no` and the
workload stays on the CPU expansion path.

### 16. GPU execution

`NativeCompute` submits and drives real Metal command buffers. Metal shader
validation passes under `MTL_SHADER_VALIDATION=1` in the gpu-tests witness
runs. The bounded profiles executed natively today: empty-root and
bindless-fragment amplification/mesh/pixel rendering, one-dimensional
direct-UAV compute, forced-opaque and non-opaque RayQuery triangle scenes.

### 17. GPU completion

Host-synchronous: every native entry point ends in `waitUntilCompleted`
before bytes are read back or output committed. GPU completion is therefore
genuinely observed, never assumed from submission. Cost: no overlap between
CPU guest execution and GPU work — a measured performance item, not a
correctness gap.

### 18. Fence signaling

`Signal` on queue or fence objects updates the completed value and fires
every `SetEventOnCompletion` registration whose value is now covered,
waking real guest events. Because execution is synchronous, signaled values
never overtake incomplete work. Dependents: guest frame pacing in the
witnesses.

### 19. Render-target readback

`CopyTextureRegion`/`CopyResource` into readback heaps copies through the
byte-backed resource model with pitch-aware layout conversion, validated in
the witnesses by exact pixel comparisons. Native renders copy the read-back
native image into guest bytes only after completion, preserving
pre-existing target bytes outside the coverage region through exact
initial-image upload.

### 20. Swapchain presentation

D3D12 command queues are now first-class swapchain devices:
`CreateSwapChainForHwnd` recognizes a live D3D12 queue, lazily mirrors the
device and queue into shadow xenora-graphics handles, allocates physical
back buffers in the graphics subsystem and creates one byte-backed
render-target COM resource per buffer in the desktop slice. `GetBuffer`
returns independently reference-counted resource objects for the physical
index, `Present` copies completed resource bytes into the graphics back
buffer with exact BGRA8 conversion (size mismatch is an error, never a
truncation), and `ResizeBuffers` requires all guest buffer references
released, creating replacement resources before retiring the old ones.
Shadow graphics handles are destroyed exactly once through a deferred drain
that preserves the graphics-before-d3d12 lock order. The audit exposed and
fixed a latent descriptor defect: RTV/DSV handles advertise an 8-byte
increment but decoding hardcoded the 32-byte CBV/SRV/UAV stride, collapsing
every RTV above index zero onto index zero; decoding now uses the heap-type
stride. A presentation event is still not treated as rendering evidence:
the witnesses verify pixels in readback memory before any present, and the
CLI trace independently prints the presented frame's FNV-1a hash and first
pixel.

## Cross-cutting unsupported surface

Ray dispatch/state objects, visualization formats, opacity micromaps,
procedural primitives, general pipeline streams, rooted mesh resources,
static samplers, root signature 1.2, shader-visible DXR traversal, GPU-side
indirect expansion, multi-queue overlap and tiled resources remain
unimplemented and produce explicit errors rather than fabricated behavior.

## Covering evidence

- `fixtures/pe/d3d12-mesh-indirect/witness.exe`: the complete compute-generated
  indirect mesh chain through public COM calls — production exit-66 with
  native execution evidence through the ordinary CLI.
- `fixtures/pe/d3d12-first-frame/witness.exe`: first-frame production
  acceptance — swapchain on a D3D12 queue, clear, fence-verified completion,
  guest readback verification of all 12,288 pixels, present, exact teardown;
  exit 66 with byte-identical presented frames on Metal and reference.
- `fixtures/pe/d3d12-multiframe/witness.exe`: 120-frame sustained acceptance —
  frame-indexed animated clears verified pixel-exact every frame, alternating
  physical buffers, per-frame fence synchronization, mid-stream resize at
  frame 60 with re-acquisition, exact present accounting and zero-reference
  teardown; exit 66 on both backends with byte-identical content.
- `fixtures/pe/d3d12-mesh-present/witness.exe`: native mesh rasterization
  directly into a swapchain back buffer — `DispatchMesh` through the pipeline
  state stream, guest verification of all 64 pixels against an exact-integer
  barycentric oracle, presented frame byte-identical across native Metal and
  reference execution (FNV-1a `a5efcf0516148e8c`).
- `fixtures/pe/d3d12-runtime/witness.exe`: the DXBC compute/graphics slice.
- gpu-tests service witnesses: exact backend call counts through the same
  production engine, Metal shader validation enabled.
- Service unit tests: strict negative validation across every stage.

## Performance baseline

Measured on Apple M1 Max through the production CLI in debug builds, three
repetitions: the 120-frame multiframe workload (22.8 million guest x86
instructions) completes in 7.07-7.47 seconds wall clock with a peak resident
set of 61.9-62.4 MB on the Metal backend, reproducible within one percent;
the reference backend completes the same workload in 6.79 seconds at 47.7 MB
peak. Execution cost is dominated by guest instruction interpretation (about
four seconds of user time either way); the native backend carries roughly
14 MB of additional device and pipeline state. The single-frame fixture
completes in about 0.21 seconds. These are baseline measurements before any
performance engineering, not optimized results.
