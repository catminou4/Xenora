# Fuzzing

The `fuzz/` crate holds libFuzzer targets for untrusted binaries, guest
instruction streams and CPU-side validation state machines. Targets are built
and run with `cargo-fuzz` on the nightly toolchain; run one target at a time and
keep generated corpora and logs under ignored `artifacts/`.

```sh
mkdir -p artifacts/fuzz/texture_tiling
cp fuzz/corpus/texture_tiling/* artifacts/fuzz/texture_tiling/
cargo +nightly fuzz run texture_tiling artifacts/fuzz/texture_tiling -- \
    -max_total_time=600 -max_len=8192
```

Run `metal_contract` the same way.

| Target | Input | Coverage |
| --- | --- | --- |
| `texture_tiling` | arbitrary bytes | RDNA 2 256B/4KB/64KB tiling descriptors, BC1–BC7 block formats, element layouts, tiled/linear round trips, out-of-range subresource queries |
| `metal_contract` | source text plus descriptor bytes | `GraphicsPass::validate_contract` and `validate_msl_source`: dimensions, color targets and clears, draws and finite positions, depth attachment consistency, constant slots, source bounds |

Both targets clamp every derived dimension and cap every allocation before it
happens, and neither creates a Metal device, queue, texture or command buffer.
The existing `instruction_stream`, `fixture`, `reference`, `runtime_services`,
`cpu_engines`, `pe_parse`, `pe_startup` and `pe_package` targets continue to
cover the decoder, interpreter, guest services and PE startup paths through
`scripts/fuzz.sh`.

Committed seed corpora live under `fuzz/corpus/<target>/`. Local campaigns on
an Apple M1 Max with cargo-fuzz 0.13.2 and rustc 1.102.0-nightly (2026-11-28),
each 601 seconds with `-max_len=8192`, reported no crashes:

- `texture_tiling`: 639,612 runs, 242 covered edges.
- `metal_contract`: 25,621,385 runs, 438 covered edges.

These are local mutation campaigns, not a proof of absence of defects. Targets
for a hazard tracker, a residency controller, pipeline cache keys and MetalFX
request validation are follow-ups once those modules exist on `main`.
