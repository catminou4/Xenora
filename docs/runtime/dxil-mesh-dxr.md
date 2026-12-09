# DXIL mesh shaders, SM 6.6 bindless heaps and DXR research profile

This page records the standalone Shader Model 6.5/6.6 research work in
`xenora-dxil` and `xenora-metal`. It is not a guest Direct3D 12 interface and
it does not claim Xbox, Windows, game or arbitrary DXC-produced shader support.

## Mesh shaders

The parser and validator admit original synthetic `as_6_5` and `ms_6_5`
containers with bounded payload, vertex, primitive and threadgroup metadata.
Deterministic negative coverage now includes the RayQuery fixture in the
positive corpus and explicitly counts more than 16,384 container/bitcode
truncations and more than 16,384 single-bit mutations; every input must either
fail cleanly or decode without panicking. Named vectors also cover a static
mesh vertex index outside the declared output capacity, a dynamic descriptor
heap index missing the `nonuniform` operand, and a descriptor heap index outside
the runtime heap. The bounded validator requires the `nonuniform` operand for
nonconstant heap indices because it cannot prove arbitrary dynamic indices
uniform; literal indices may omit it. The focused container suite passed 12/12
locally, and the complete `xenora-dxil` test target set passed 21+12+27.
The CPU reference executes amplification and mesh threadgroups, including
payload publication, mesh output counts, vertex and primitive output,
`SV_PrimitiveID` and `SV_CullPrimitive`. The reference rasterizer consumes
those meshlets and can run a bounded pixel shader. Pixel input signatures now
have an additional bounded form consuming scalar flat `SV_PrimitiveID` in
addition to position and color. CPU rasterization and native Metal mesh
pipeline compilation both implement this bounded form.

`fixtures/dxil/oracle.py` is an independent Python oracle. It executes
`crates/dxil/examples/oracle_witness.rs`, then re-derives and compares the
complete outputs rather than trusting Rust-side expectations: meshlet ordering,
payload-driven primitive IDs, exact vertex/index/primitive data, perspective
interpolation of vertex color, flat `SV_PrimitiveID`, `SV_CullPrimitive` clear
output, packed signed/unsigned dot products, 32/64-bit atomic results and
`waveMatch`/prefix words. A second two-triangle mesh shader emits adjacent
left/right primitives with distinct flat primitive IDs 1 and 2 and different
vertex-color gradients. Mesh threadgroup zero culls the right primitive and
mesh threadgroup one culls the left primitive through `dx.op.groupId`, so the
two mesh groups contribute complementary primitives rather than duplicate
geometry. The primitive-input pixel shader scales IDs by exactly 0.25 so
UNORM8 red remains distinguishable (64 versus 128); the oracle independently
rasterizes both primitives and verifies nine covered pixels for each ID while
green/blue retain perspective-correct vertex interpolation. The oracle passed
locally for 2+2 meshlets and 18 covered pixels; deliberately mutated
primitive-image words were rejected. Arbitrary clipping cases remain outside
the witness.

The newer amplification-selection pair makes payload provenance explicit. Three
amplification candidates write a three-word payload; candidates zero and one
select meshlet slots zero and one with distinct primitive-ID bases, while the
final candidate sets a zero mesh-threadgroup count and is absent from the CPU
meshlet list. The two surviving meshlets therefore carry primitive IDs 1/2 and
2/3 rather than repeated payload data. CPU raster output has nine red-64 and
nine red-191 pixels in the primitive-input witness. Zero-sized mesh grids are
no-ops in Xenora's bounded CPU reference rather than hard errors. The original
middle-candidate variant also passed on CPU, but on the Apple family 7 Metal
host the mesh launched after that middle zero-sized group was not visible; the
checked-in witness deliberately places the rejected candidate last rather than
claiming undefined or unproven host ordering behavior.

The bounded triangle profile lowers to Metal 3 object, mesh and fragment
shaders. The native backend creates and caches the three-stage mesh render
pipeline, including a persistent binary-archive path, and draws one bounded
mesh threadgroup grid. On one Apple M1 Max with Metal API and shader validation
enabled, native output exactly matched the CPU reference for the direct mesh
pipeline, a fresh persistent-archive round trip, cache reuse, a positive
`SV_CullPrimitive` all-clear witness, and the two-primitive varying flat-ID
witness, the payload-select rejection/distinct-payload witness, and the bounded
bindless fragment witness described below. The fragment input uses Metal's
documented nested vertex/primitive input structure when primitive data is
consumed. The native integration target passed 26/26 in the latest local run.

Indirect mesh command-buffer encoding exists behind runtime capability
detection. Apple family 9 is required for mesh draws in indirect command
buffers; the Apple family 7 test host verified only the structured refusal, so
indirect mesh execution remains unverified. Line topology, broader payload
layouts and arbitrary mesh shaders remain unsupported.

A separate bounded trusted-MSL raster witness now executes one untextured
triangle draw through `MTLIndirectCommandBuffer`/`executeCommandsInBuffer`.
The indirect command inherits the outer encoder pipeline and vertex buffers on
the Apple family 7 host and exactly matches the CPU raster output; three
focused repetitions passed. This is classic draw-command evidence only. It is
not a D3D12 command signature, not GPU-generated count/argument execution, and
not indirect mesh execution.

## Shader Model 6.6 operations and bindless sampling

The CPU profile covers the original synthetic fixtures for packed integer dot
products, bounded 32/64-bit raw-buffer atomics, wave match/prefix operations,
`ResourceDescriptorHeap`, `SamplerDescriptorHeap`, `createHandleFromHeap` and
`annotateHandle`. Heap handles carry explicit resource/sampler tag checks and
semantic index bounds in the admitted profile.

`compile_bindless_raster` lowers the bounded texture2D/sampler pixel witness
to a Metal argument-buffer descriptor table. Texture heap entries occupy the
first consecutive Metal 3 GPU resource-ID words and sampler heap entries follow
them. The generated shader validates finite coordinates and exact handle tags
before sampling, clamps indices as defense-in-depth, and samples at explicit
LOD zero. `NativeCompute::render_bindless_rgba8` creates bounded shared RGBA8
textures, writes their GPU resource IDs and argument-buffer-capable sampler IDs
into the table, declares legacy texture usage and attaches a residency set when
the runtime provides one, renders the fixed one-triangle witness and reads back
exact pixels.

Two runtime details are required for correct Metal 3 behavior: shaders are
compiled explicitly as Metal Shading Language 3.1, and samplers are created
with `supportArgumentBuffers` when the runtime exposes that descriptor
property. Without the sampler flag the opaque sampler resource ID is not valid
for argument-buffer use. The implementation validates tier-2 argument-buffer
support and refuses unsupported devices rather than falling back silently.

`compile_mesh_pipeline_bindless` uses the same descriptor-table ABI for the
bounded mesh fragment stage. `NativeCompute::render_bindless_mesh_rgba8` builds
the texture/argument-buffer table, binds it at fragment buffer zero and declares
the referenced textures for fragment reads while executing the object/mesh
pipeline. This remains limited to RGBA8 texture2D sampling in the fragment
stage; object, mesh and compute stages do not consume descriptor heaps.

Local evidence on one Apple M1 Max with `MTL_SHADER_VALIDATION=1`: the complete
`native_metal` integration target passed 26 tests, including exact CPU/native
pixel parity for an 8x8 classic-raster witness whose left half dynamically
selects a red heap texture and whose right half selects a blue heap texture, and
exact CPU/native parity for the payload-select mesh pipeline using the same
bindless fragment shader. Fixed-index and dynamic-index argument-buffer smoke
tests also passed repeated local runs. `cargo test -p xenora-dxil`, clippy for
`xenora-dxil`/`xenora-metal`, and the deterministic fixture `generate.py
--check` passed.

## RayQuery ray tracing

The admitted Shader Model 6.5 compute profile now includes a deliberately
bounded DXR `RayQuery` subset. The validator accepts one `AllocateRayQuery`
object with bounded template flags zero or `RAY_FLAG_FORCE_OPAQUE`, a
`RayQuery_TraceRayInline` call whose acceleration-structure handle is the SRV
ray-tracing acceleration-structure resource shape at binding zero, `Proceed`,
`Abort`, committed status/triangle distance/primitive/instance/barycentric
reads, ray flags, world ray origin/direction and `RayTMin`. A second bounded
fixture exercises the non-opaque triangle candidate path with
`CandidateType` and `CommitNonOpaqueTriangleHit`: the CPU interpreter keeps
front-to-back CPU-reference candidates, reports one candidate, and the shader
uses lane-parity control flow to commit the candidate in even lanes and reject
it in odd lanes before completing traversal. Procedural primitives, most
candidate inspection operations, object/world matrices and multiple concurrent
query objects remain outside the admitted profile.

The CPU interpreter executes that profile through an explicit host-supplied
acceleration-structure trait. Its integration test uses the independent
software BVH in `xenora-ref` as the implementation behind that trait. Because
the forced-opaque template commits fixed-function intersections, so the closest-hit answer is
complete when `TraceRayInline` returns and `Proceed` is false. The non-opaque
fixture instead proves bounded candidate commit/reject control flow; it is not
a general alpha-test or multi-hit implementation.

The MSL lowering emits `metal::raytracing` compute code. Metal builds a real
BLAS and TLAS, binds the TLAS at compute buffer index 11, declares the BLAS
resources resident and performs the opaque closest-hit intersection in the
generated shader. Non-opaque traces lower to a persistent Metal
`intersection_query`, drive candidates with `next()`, expose triangle candidate
type through the bounded API and lower `CommitNonOpaqueTriangleHit` to
`commit_triangle_intersection()`. The original opaque witness uses one triangle
in the BLAS and two TLAS instances (one translated away, one identity). It checks exact hit status,
distance, barycentrics, primitive/instance IDs, ray flags, world ray vectors
and `RayTMin` in every lane. The non-opaque witness uses the same scene marked
non-opaque and lane-parity control flow: even lanes commit the candidate and
odd lanes reject it. On one Apple M1 Max with
`MTL_SHADER_VALIDATION=1`, both native outputs exactly matched the CPU
interpreter output and the independent software-BVH expectation; the full
23-test native suite passed. This is evidence for bounded synthetic scenes on
one Apple GPU, not general DXR compatibility and not Xbox hardware evidence.
The separate synthetic guest ray-tracing service documented in
[guest ray tracing](guest-raytracing.md) remains distinct from this DXIL path.

The original PE32+ mesh-indirect witness now also performs this bounded
RayQuery path through the desktop D3D12 COM service. The guest queries
`ID3D12GraphicsCommandList4`, builds an update-enabled one-triangle BLAS and a
two-instance TLAS, dispatches `rayquery-compute.dxil` through a compute
pipeline with direct root SRV/UAV descriptors, performs an invariant BLAS
position refit followed by a TLAS transform update, and dispatches again. Exact
readback requires all 32 lanes to report instance 1 at distance 1.0 before the
updates and instance 0 at distance 0.5 afterward. The BLAS geometry is
non-opaque, while that first query uses `RAY_FLAG_FORCE_OPAQUE`. The guest then
dispatches `rayquery-nonopaque-compute.dxil` against the updated scene. Exact
readback requires every lane to see one triangle candidate, even lanes to
commit it at distance 0.5 and odd lanes to reject it through control flow and
commit nothing. This extends the same synthetic CPU-reference D3D12 evidence;
it is not a DXR state object, not `DispatchRays` and not native execution of
the COM service operations.


## Desktop D3D12 service profile

A separate bounded guest-facing D3D12 slice now exists in `xenora-loader`.
Versioned `ID3D12Device5`/`6`/`7` and `ID3D12GraphicsCommandList4`/`5`/`6`
interfaces use their public IIDs and researched vtable ordering while forwarding
to the same underlying device and command-list state. This is COM dispatch
infrastructure plus a narrow CPU-reference implementation, not general DirectX
12 compatibility.

`CreatePipelineState` accepts only the bounded pipeline-state-stream profile
needed by the original synthetic mesh witness: an empty root signature,
amplification/mesh/pixel DXIL bytecode, no vertex input or depth output, and one
RGBA8 render target. `ID3D12GraphicsCommandList6::DispatchMesh` executes that
pipeline through the DXIL CPU mesh implementation and writes the bound render
target. A focused test compares the result with an independently calculated
triangle coverage and interpolation oracle.

The service exposes public mesh/compute execution-backend traits plus the
neutral `MeshPipeline`, `MeshHeapResources`, `ComputeRayScene` and
`ExecutionEvidence` types. The CPU interpreter remains the default semantic
oracle and validation backend. Production native backend selection exists:
`xenora run --graphics-backend metal` probes the device once into a
`CapabilityProfile` (Apple GPU family 7 object/mesh pipelines, family 9 mesh
indirect command buffers, argument-buffers tier 2, raytracing) and installs
native Metal backends implemented once in `xenora-metal`'s DXIL execution
engine. The empty-root mesh path covers pipelines with no descriptor heaps and
preserves existing render-target bytes through exact initial-image upload; the
bounded SM 6.6 fragment bindless path covers a shader-visible resource heap of
contiguous RGBA8 texture2D SRVs with the service's bounded nearest/clamp
sampler entries. The payload-select amplification/mesh pipeline using
`bindless-pixel.dxil` then executes through native Metal and exactly matches
the analytic two-triangle red/blue coverage oracle. The native mesh profile
requires an amplification stage because the Metal object/mesh pipeline is an
object/mesh pair; mesh-only pipelines execute through the CPU reference.
Unsupported heap shapes and mesh-only pipelines degrade to the CPU reference
with classified evidence rather than failing or reporting false native
execution: the service counts native executions, no-backend reference
executions and backend-declined reference fallbacks separately, the CLI prints
the evidence line at exit, and CPU execution is never reported as native GPU
execution. The gpu-tests harness verifies exact backend call counts through
the same production engine implementation; there is no separate test-only
native implementation. This is bounded production execution of the synthetic
research profiles, not general rooted or bindless D3D12 execution and not game
compatibility.

The command-signature parser covers the public x64 layouts and strict argument
ordering/stride/root-compatibility rules. CPU-reference `ExecuteIndirect`
currently expands bounded compute dispatch, mesh dispatch and indexed-draw
records. Compute supports optional count buffers, root constants and direct
CBV/SRV/UAV views; mesh dispatch supports the tightly packed grid dimensions
needed by the synthetic witness. Indirect vertex- and index-buffer arguments
use their complete public 16-byte view payloads rather than inheriting size,
stride or format from prior state. One incrementing constant is supported with
the documented per-invocation zero-based command counter and post-call reset.
Indexed execution accepts 16-bit or 32-bit index buffers, bounded
start-index/base-vertex arithmetic and a single-instance triangle-list draw
through the existing SM5 CPU raster path. Focused tests cover strict negative
validation, an exact compute dispatch witness, exact incrementing-constant
outputs and reset behavior, exact indirect mesh raster output and a
direct-plus-indirect indexed draw whose covered pixels are exactly the solid red
output of an original SM5 fixture. The mesh indirect witness is now compute
driven in the CPU-reference service: an original SM 6.6 compute fixture writes
the count word at byte zero and the tightly packed `1,1,1` DispatchMesh record
at byte 256 before `ExecuteIndirect` consumes both locations.

The first PE32+ GPU-driven increment now exists as
`fixtures/pe/d3d12-mesh-indirect/witness.exe`. The original freestanding guest
uses public COM vtable slots to create an `ID3D12Device5` pipeline-state-stream
mesh pipeline, a direct-root-UAV compute pipeline, a command signature and the
render/readback resources. It dispatches the compute shader, which writes count
1 at byte zero and the `3,1,1` DispatchMesh record at byte 256; it then switches
to the payload-select mesh pipeline, calls `ExecuteIndirect` with a maximum of
four commands, copies the argument buffer and render target to readback memory,
and verifies both the exact generated words and the exact 18-covered-pixel
raster output. The amplification shader rejects its final candidate through a
zero mesh grid, while the two surviving payload-distinct meshlets sample two
SM6.6 descriptor-heap textures through `ResourceDescriptorHeap` and
`SamplerDescriptorHeap`. The witness checks exact red output on the left and
blue output on the right.
It also queries `ID3D12Device6`/`7` and `ID3D12GraphicsCommandList6`, rejects
an undersized command-signature stride, proves a zero count buffer draws nothing before rendering, renders the same pipeline into a
separate target through direct `DispatchMesh`, and verifies that target exactly.
The same guest passed locally on the x86-64 interpreter and the ARM64 dynamic
binary translator at scheduler quanta 1 and 64. This is CPU-reference D3D12
execution of an original synthetic guest by default, not native Metal indirect
execution and not game compatibility.

The same unmodified PE32+ guest now executes natively through the ordinary
production runtime: `xenora run --pe fixtures/pe/d3d12-mesh-indirect/witness.exe
--experimental --graphics-backend metal --trace` installs the production Metal
backends from the probed device capability profile, and the guest reaches its
final exit-66 verification. On the Apple M1 Max development host the exit
evidence line reports exactly two native mesh renders and four native compute
dispatches with zero reference fallback — the indirect-argument compute pass
and all three forced-opaque/non-opaque RayQuery dispatches execute through
native Metal, the positive indirect record and the later direct `DispatchMesh`
rasterize through native Metal, and the zero-count indirect call never reaches
the backend. The `--graphics-backend reference` control run reports the same
workload as four reference compute dispatches and two reference mesh renders
with zero native execution, so the classification never confuses CPU execution
for native GPU execution. Indirect count/argument expansion and all
COM/resource bookkeeping still execute through the CPU-reference service, and
mesh indirect command buffers are capability-refused on Apple family 7/8
hardware (`meshIndirect=no` in the installation evidence) because they require
Apple GPU family 9. A gpu-tests service test additionally verifies exact
backend call counts for the same guest through the same production engine on
both CPU engines at quantum 64. This is bounded native execution of an original
synthetic guest through production backend selection. It is not native
`ExecuteIndirect` command encoding, general native compute execution, or game
compatibility.

`GetRaytracingAccelerationStructurePrebuildInfo` validates bounded bottom- and
top-level inputs, checks referenced guest buffers and writes deterministic
256-byte-aligned CPU-reference result/scratch/update sizes. The command list can
also build a deliberately bounded CPU-reference acceleration-structure
representation: triangle BLAS construction supports indexed or non-indexed
`R32G32B32_FLOAT` vertices with optional object transforms, while TLAS
construction validates public 64-byte instance descriptors and references to
already built BLAS addresses. Clone and compact copies preserve the decoded
representation, and postbuild emission supports compacted/current size queries.

Serialization copy mode writes a deterministic Xenora CPU-reference format for
opaque triangle BLAS and TLAS objects. Its first 64 bytes expose the public
serialized-header fields (driver identifier, serialized/deserialized sizes and
dependent-pointer count), followed by one 64-bit BLAS pointer per TLAS instance
and a length-checked typed payload. Applications can relocate those post-header
pointers before deserialization; the focused witness serializes one BLAS and a
one-instance TLAS, obtains exact 256-byte serialized sizes and pointer counts
through postbuild serialization query type 2, rewrites the TLAS pointer to a
new BLAS destination, deserializes both objects in dependency order, verifies
exact triangle/instance metadata and traces a ray through the deserialized TLAS
with hit distance 1.0. A corrupted typed payload fails with `E_INVALIDARG`.
`CheckDriverMatchingIdentifier` recognizes Xenora's identifier as compatible,
reports application-specific driver-state requests as unsupported, an unknown
GUID as unrecognized and a changed opaque version as incompatible.

This serialized representation is intentionally not a Windows or hardware
acceleration-structure binary format and is not portable to another
implementation. It is limited to opaque triangle geometry. Deserialization is
also stricter than hardware in one respect: because the CPU-reference TLAS is
materialized immediately, every referenced destination BLAS must already have
been deserialized or built. Visualization decode, non-opaque serialization,
opacity-micromap blocks and later population of dependent BLAS destinations
remain unimplemented.

`CreateComputePipelineState` also accepts the bounded SM6 compute profile in
addition to the original SM5 DXBC profile. For the original forced-opaque
`rayquery-compute.dxil` fixture, opaque BLAS/TLAS builds are mirrored into the
independent `xenora-ref` software BVH. A direct root SRV can name the TLAS GPU
virtual address and a direct root UAV receives the compute output; dispatch
runs through the DXIL CPU interpreter. The focused D3D12 witness creates the compute pipeline through a pipeline-state
stream, builds the same one-triangle BLAS with translated-away and identity TLAS
instances used by the standalone DXIL witness (opaque in the focused service
witness), dispatches one 32-thread group
and verifies all 32 output lanes exactly, including hit distance, barycentrics,
primitive index and instance index 1. It then performs an in-place TLAS update
that swaps the instance transforms and verifies a second exact dispatch now
commits instance index 0. This integration is limited to direct or descriptor-table SRV/UAV/CBV bindings plus
root-constant CBV bindings, bounded opaque/non-opaque triangle scenes and the two bounded RayQuery fixtures; it
is not DXR pipeline state-object execution.

TLAS instance-transform updates and bounded BLAS triangle-position refits are
supported when the original build used `ALLOW_UPDATE` and the update uses
`PERFORM_UPDATE`. BLAS updates enforce the public invariant input exactly in
this slice: geometry count, flags, transform presence, formats, counts, stride
and index contents cannot change; vertex-buffer contents and transform values
may change. A top-level structure is updated after the bottom-level refit
before traversal, matching the public staleness rule. The witness above
verifies that traversal observes both updates: the moved TLAS instance commits
and the z-shifted triangle halves the hit distance. Tools-visualization formats,
procedural primitives and opacity micromaps remain unimplemented.

This is not a hardware or Windows acceleration-structure binary format. State
objects, `DispatchRays`, shader-visible DXR traversal, refit/update builds,
tools-visualization formats, opacity micromaps, procedural
primitives, ray-dispatch indirect commands, instanced indexed draws, general
rooted mesh resources and arbitrary pipeline streams remain unimplemented.

`d3d12.dll` also registers the public versioned root-signature deserializer
entry point. `D3D12CreateVersionedRootSignatureDeserializer` recognizes the
versioned deserializer IID, parses the original DXBC RTS0 payload and owns the
guest-memory backing for returned descriptors. The implemented conversion
surface is the codec's existing version 1/2 subset (root signatures 1.0 and
1.1): `GetRootSignatureDescAtVersion` writes the normalized public descriptor
layout while preserving the Shader Model 6.6 heap-directly-indexed root flags,
and `GetUnconvertedRootSignatureDesc` returns the original-version descriptor.
Static samplers, root signature 1.2, malformed/truncated containers and the
legacy unversioned deserializer interface remain explicit failures or outside
this bounded slice. `CreateRootSignature` accepts the same heap-directly-indexed
flags for global root signatures and rejects their documented invalid
combination with `D3D12_ROOT_SIGNATURE_FLAG_LOCAL_ROOT_SIGNATURE`.

## Remaining boundaries

Bindless buffer heaps, object/mesh/compute-stage heap access, general
sampler/filter/model combinations and non-RGBA8 textures remain unsupported.
The RayQuery profile does not yet cover procedural primitives, alpha-texture
decisions, multi-hit traversal witnesses beyond the bounded single candidate,
candidate/matrix operations, mesh or pixel stages, or arbitrary DXC-produced
ray-tracing shaders. Indirect mesh execution
on capable indirect-command-buffer hardware, complete D3D12 DXR execution,
general D3D12 pipeline streams/resources, PE32+ end-to-end GPU-driven witnesses,
broader controlled benchmarks, Windows/Xbox comparison and game execution remain unsupported or
unverified. A correctness-gated local `mesh_paths` benchmark now compares tiny indexed-direct,
classic indirect and mesh-direct witnesses, but it measures host-synchronous submission/readback
overhead on one host rather than representative GPU throughput. Independent maintainer acceptance is pending.
