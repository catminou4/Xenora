# Zstandard DirectStorage to D3D12 COM resources

This document records the bounded Zstandard decoder in `xenora-compress` and
the DirectStorage bridge that writes decoded bytes into live COM
`ID3D12Resource` objects and signals live COM `ID3D12Fence` objects.

## Clean-room decoder boundary

`xenora_compress::zstd` is original safe Rust under `#![forbid(unsafe_code)]`.
It implements the public RFC 8878 frame format without linking or invoking a
host Zstandard library: standard and skippable frames, concatenated frames,
window and content-size validation, raw/RLE/compressed blocks, canonical
Huffman literals in one-stream and four-stream form, treeless literals, FSE
sequence decoding, repeat offsets, the low 32 bits of the xxHash-64 content
checksum, raw dictionaries and formatted `0xEC30A437` dictionaries with their
entropy tables, initial offsets and history.

Decoding is bounded. Inputs are capped by the caller, the advertised window is
rejected above 64 MiB, output is capped independently, block sizes are checked
against the RFC bound and all entropy tables must satisfy their normalization
and completeness rules. Malformed input returns a typed error rather than
panicking. The Metal DirectStorage codecs do not implement Zstandard; that GPU
path refuses the codec explicitly instead of silently falling back.

Test vectors are deterministic files generated out-of-tree with the public
`zstd` command-line tool and embedded in the repository. They cover empty,
small, random-ish, multi-block/treeless, Huffman one-stream/four-stream,
direct Huffman weights, checksummed frames, raw dictionaries and formatted
dictionaries. Frame-header unit vectors explicitly cover all four
frame-content-size field widths, including the two-byte `+256` rule, exact
window-descriptor arithmetic and dictionary-ID field widths. A committed
sequence vector completes the six `Offset_Value`/`ll0` repeat-offset shapes
not all reached by ordinary compressor output, while handcrafted compressed
blocks cover RLE sequence tables and independent LL/OF/ML table reuse;
predefined and custom FSE modes are scanned in the CLI corpus. Deterministic
hostile-input coverage comprises byte-by-byte truncation of the medium
vector, 1,024 random-bitstream probes and 16,384 mutation/truncation/append
cases. Parser unit vectors reject invalid FSE normalized sums, non-Kraft
Huffman weights, bad backward-bitstream padding, window/block resource bombs
and repeat offsets without history. The test-time generator is not a build or
runtime dependency.

## COM resource and fence resolution

The guest `dstorage.dll` adapter now accepts
`DSTORAGE_COMPRESSION_FORMAT_ZSTD` (`2`) and decodes through the bounded CPU
decoder in `xenora-streaming`. For compressed file sources it retains the
documented 16-byte source-offset alignment check.

For buffer and texture destinations, object resolution is deliberately
unambiguous:

1. a live registered COM object is interpreted only as its registered type;
2. an `ID3D12Resource` receives the DirectStorage write;
3. otherwise the legacy opaque `xenora_graphics.dll` handle path is tried for
   compatibility with the existing witnesses;
4. foreign, released or type-incompatible pointers are refused with
   `E_INVALIDARG` and are never reinterpreted as another kind of handle.

Buffer writes validate `offset + size` against the live resource extent and
require exact equality with `uncompressed_size`. Texture-region writes use
Xenora's tightly packed mip/slice backing layout, validate the public
six-plane box against the selected mip extent and require exact byte counts.
Multiple-subresources writes fill subresources in mip order from
`FirstSubresource` and require exact total size. This validates descriptor
shape and writable backing, but Xenora does not yet model the full D3D12
barrier/state machine, so no `COPY_DEST` transition-state conformance claim is
made. Reserved/tiled resources, GPU-private backing and the `TILES`
destination remain unsupported.

`IDStorageQueue::EnqueueSignal` first checks for a live COM `ID3D12Fence`;
when present, completion at `Submit` advances that exact fence and fires all
events registered through `SetEventOnCompletion` whose threshold was reached.
If the pointer is not a live COM fence, the legacy opaque graphics-fence path
is used. Null, released and foreign pointers record `E_INVALIDARG` rather than
falling through silently.

## Evidence and limits

The direct loader integration test creates synthetic COM objects through the
same import dispatch used by guests. It writes Zstd payloads into an upload
buffer, a texture region and multiple mip subresources, writes stored-block
GDeflate payloads into a second live COM texture through texture-region and
multiple-subresources destinations, verifies the bytes through
`ID3D12Resource::Map`, observes the exact COM fence value and Win32 event, and
covers checksum corruption, wrong COM type, texture bounds and a
released-resource tombstone.

The original freestanding PE32+ witness in
`fixtures/pe/dstorage-zstd-d3d12/` writes compressed payloads to the synthetic
`C:` drive, opens them through `IDStorageFile`, streams a 132096-byte
multi-block Zstandard frame into a buffer, streams one Zstandard mip through a
texture region and the remaining mips through multiple subresources, repeats
that texture-region/multiple-subresources coverage with stored-block GDeflate
payloads into a second live COM texture, waits on a real event signaled
through a COM fence, verifies every texture and buffer byte, and then consumes
the buffer in the existing original DXBC compute pipeline. It also covers a
one-bit checksum corruption through both `IDStorageStatusArray` and the queue
error event, an unaligned compressed file offset, an out-of-bounds texture
box, a live COM object of the wrong type and a released resource. The same
image passes locally on the ARM64 DBT and x86-64 interpreter at quanta 1 and
64. `build.sh --check` also authenticates deterministic regeneration of the
stored-block GDeflate vectors shared by the direct test and PE witness.

This is synthetic local evidence only. It does not claim bit-for-bit agreement
with Microsoft DirectStorage beyond the public format and ABI surface used in
the witness, GPU decompression, Xbox hardware behavior, commercial-title
assets or independent maintainer acceptance.
