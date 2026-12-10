# Indexed buffer memory and atomics

`buffer_load_dwordx2`, `buffer_load_dwordx4`, `buffer_store_dwordx2`,
`buffer_store_dwordx4`, `buffer_atomic_add` and `buffer_atomic_cmpswap` extend
the original lane-indexed fixture memory model. The exact bounds are in
[ADR 0005](../adr/0005-mubuf-shared-output-memory.md); this page records the
implementation contract for compiler and validation work.

## Addressing

The implemented encodings use VGPR data and index operands, a four-SGPR
resource, `idxen`, zero immediate offsets and all other flags clear except
GLC on returning atomics. SGPRs
0–3 select the read-only input and SGPRs 4–7 select the output. With the fixed
four-byte stride, the index operand is the word index. The output is a
dispatch-wide image. This narrowed subset requires the first data VGPR to
be aligned to the number of data registers (two or four for multi-word
operations, two for compare-and-swap). LLVM also assembles unaligned VGPR
ranges on gfx1030, which remain outside this synthetic subset.

A multi-word load evaluates each component independently. Missing components
read as zero. A multi-word store drops only the missing components. Atomics
are word granular: an out-of-range atomic has no effect, and a returning
out-of-range atomic yields zero.

## Typed formatted buffers

The `MTBUF` subset covers non-D16 `tbuffer_load_format_x`, `_xy` and
`_xyzw` plus the matching stores. The encodings use VGPR data and
record-index operands, a four-SGPR resource, `idxen`, zero immediate,
vector and scalar offsets, and clear cache/control bits. SGPRs 0–3 select
input and SGPRs 4–7 select output. The synthetic register contract requires
an aligned pair or quartet of consecutive data VGPRs for XY or XYZW.

| Instruction width | Supported memory formats | Record bytes |
| --- | --- | ---: |
| X | `32_UINT`, `32_SINT`, `32_FLOAT` | 4 |
| XY | `32_32_UINT`, `32_32_SINT`, `32_32_FLOAT` | 8 |
| XY | `16_16_UNORM`, `16_16_SNORM` | 4 |
| XYZW | `32_32_32_32_UINT`, `32_32_32_32_SINT`, `32_32_32_32_FLOAT` | 16 |
| XYZW | `8_8_8_8_UNORM`, `8_8_8_8_SNORM` | 4 |
| XYZW | `16_16_16_16_UNORM`, `16_16_16_16_SNORM` | 8 |

All names have the `BUF_FMT_` prefix. The 32-bit integer and floating-point
formats move exact dwords in this synthetic model. Normalized formats pack
successive components in little-endian order within complete dwords and use
one binary32 VGPR per component. An unsigned normalized (UNORM) load divides
the unsigned integer by its maximum. A signed normalized (SNORM) load
sign-extends the integer, divides by the positive signed maximum, and clamps
the most negative code to -1. A normalized store clamps to [0, 1] or [-1, 1],
multiplies in binary32 by the relevant positive integer maximum, and rounds
to nearest with ties to even. NaN becomes zero, infinities clamp, and SNORM
-1 stores as the negative of the positive maximum. The public AMD RDNA 2
guide establishes the formats and floating-point register type; component bit ordering, exact rounding,
NaN and endpoint choices are Xenora's bounded conversion contract. Xbox
hardware behavior for those cases remains unknown.

The tightly packed synthetic resource has base zero, stride equal to the
format's memory payload, no swizzle and no ADD_TID. An unsigned record index
addresses `index * (record_bytes / 4)` dwords. Scaling and range checking
use widened arithmetic, so large indices cannot wrap onto valid records.
Following the public guide's formatted-access rule, the entire record must
fit the selected memory image. An out-of-range load writes zero to every
component VGPR and an out-of-range store drops the complete record. Store
footprints are proved disjoint using the actual packed memory-word count,
with the original affine no-wrap requirement on the raw VGPR record index.

Sub-dword record payloads, component-count mismatches, XYZ, D16, nonzero
offsets, cache-control bits, general bases/strides, swizzling and ADD_TID
remain explicit refusals. The existing synthetic ABI and tests do not
establish arbitrary AMD V# resource support or Xbox game execution.

Local validation on Apple M1 Max (macOS 27.2.1) passed 36 normalized
conversion and indexing cases, six 32-bit record-boundary cases, and 14
original MTBUF32 cases with Metal API and GPU shader validation enabled.
Both CPU references agreed with separately derived expectations, including
literal nearest-even ties and distinct raw stores that expose out-of-range
loads. LLVM gfx1030, the decoder, and the reference agreed on 182 new
fixture instruction comparisons. Two read-only independent reviewers
confirmed the source-derived encodings and numerical test expectations.
Independent native acceptance remains pending.

## Determinism rule

Metal does not give a cross-thread ordering that matches the CPU interpreters.
The compiler therefore accepts only statically disjoint output writes. Address
expressions must be affine lane expressions within the bounded dispatch. A
normal store's or atomic's own lanes must not overlap, normal and atomic footprints must
not overlap, and two atomics must not overlap. This is deliberately stricter
than the architecture: overlapping atomics are meaningful hardware operations,
but their interleaving cannot be validated exactly with the present CPU and
Metal oracles.

The compiler checks the static rule before MSL generation. The CPU reference
independently proves address ranges from their endpoints, and the independent
semantic-review interpreter enumerates the address values for all 4,096
possible dispatch lanes. Both reserve the proposed word footprints, including
out-of-range components, before executing writes. They also check actual
written output words for overlap. A runtime input-dependent address can be
used for a load but cannot establish a disjoint output write.

## Waits and Metal lowering

A returning atomic is a vector-memory read: its old value is unavailable until
`s_waitcnt vmcnt(0)`. A non-returning atomic is a vector-memory write and uses
the existing `s_waitcnt_vscnt null, 0` completion rule. Multi-word loads use
`vmcnt`; multi-word stores use `vscnt`.

When a kernel contains buffer atomics, the output parameter is
`device atomic_uint*`. `buffer_atomic_add` lowers to relaxed
`atomic_fetch_add_explicit`. Compare-and-swap lowers to a relaxed
`atomic_compare_exchange_weak_explicit` retry loop that preserves the exact
RDNA compare-and-swap result: no write occurs when the memory word differs
from the compare operand. Normal stores in such a kernel use relaxed
`atomic_store_explicit` because the output pointer type is atomic; their
statically disjoint footprints make this ordering sufficient. Kernels without
atomics keep the plain `device uint*` output parameter.

Compute translation supplies `CompiledShader::compute_output`, with
`SharedIndexed` for indexed memory forms and `LaneLocal` for the original
lane-local ABI. The CLI and native known-answer tests select
`NativeCompute::run_words_zeroed` for the shared contract, matching both CPU
interpreters, and `run_words` for the lane-local poison-fill diagnostic.
Graphics translation has no compute output contract.

Encoding and operation descriptions come from the public AMD RDNA 2 ISA
manual (sections 4.4 and 8.1 and Table 35) and the pinned public AMD XML.
Metal atomics follow the Metal Shading Language specification, sections 2.6
and 6.16. These are spec-derived synthetic ABI checks on Apple Silicon.

Local Apple M1 Max verification passed eleven native Metal known-answer programs
with API and shader validation enabled, including a partial final component and
a two-word load at index `0xffffffff` into v254:v255 and byte stores that
distinguish the metadata-selected zero and poison output fills. The LLVM comparison
covered 52 instructions in the five assembled fixtures, including all six new
forms. Both CPU interpreters passed the independent boundary cases and
refused input-dependent or constant overlapping output addresses.

The checked-in multi-word and atomic fixtures now also run as one headless
acceptance case (`tests/acceptance/tests/v9_mubuf_fixtures.rs`): the expected
words are derived by hand from each fixture's assembly and this ABI, the
production reference interpreter reproduces them without a GPU, and the
compiled MSL reproduces them on a native Metal device with API and shader
validation enabled (`run_words_zeroed` supplies the zeroed shared image).
That evidence promoted `buffer_load_dwordx2`/`_x4`, `buffer_store_dwordx2`/`_x4`,
`buffer_atomic_add` and `buffer_atomic_cmpswap` to `fixture verified` (#2511).
Independent review of this acceptance evidence remains pending.

The narrow forms follow the same procedure in
`tests/acceptance/tests/v9_mubuf_subdword_mtbuf_fixtures.rs`. For the
sub-dword `MUBUF` fixtures the lane-isolated output starts at the poison word
`0xa5a5a5a5`, so a byte store keeps the upper three bytes and a halfword
store keeps the upper halfword. For the `MTBUF` fixtures the typed output
image starts zeroed, and a record that does not fit is dropped whole. The
suite covers `buffer_load_ubyte`/`sbyte`/`ushort`/`sshort`,
`buffer_store_byte`/`short` and the six non-D16 32-bit
`tbuffer_load/store_format_x`/`_xy`/`_xyzw` forms. The headless CPU case and
the ignored native Metal case passed locally, moving those twelve rows to
`fixture verified` (`#526`). Independent review remains pending.
