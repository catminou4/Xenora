# Compression codecs in xenora-compress

`xenora-compress` is a safe-Rust crate (`#![forbid(unsafe_code)]`) that links no
host compression library. This page lists the general-purpose codecs added on
top of the Microsoft codecs described in [cabinet.dll compression and Cabinet
archives](cabinet-compress.md), what each one is checked against, and what that
evidence does not show. Everything was written from public specifications:
RFC 8878 (Zstandard), the LZ4 block and frame format descriptions, RFC 1950,
1951 and 1952 (zlib, DEFLATE, gzip), the xxHash algorithm description, MS-CAB
and MS-LZX/MS-PATCH.

## What is implemented

| Codec | Module | Direction | Notes |
| --- | --- | --- | --- |
| Zstandard | `zstd` and `zstd::encode` | decode and encode | The decoder predates this work. The encoder writes raw, RLE and compressed blocks; raw, RLE, Huffman (one and four stream) and treeless literals; predefined, RLE, FSE-compressed and repeat sequence tables; repeat offsets; an optional content size and xxHash-64 checksum; raw or formatted dictionaries. Levels 1 to 9, window exponent 10 to 26. |
| LZ4 block and frame | `lz4` | decode and encode | Levels 1 to 12 (level 1 is a single-probe parser, 2 to 12 hash chains). Frame block sizes 64 KiB to 4 MiB, independent or linked blocks, block and content checksums, content size, dictionaries and dictionary ids, skippable frames, concatenated frames. Legacy frames are recognized and refused. |
| xxHash32 | `lz4::xxh32`, `lz4::Xxh32` | one-shot and streaming | Used by the LZ4 frame header and checksums. |
| DEFLATE, zlib, gzip | `deflate` | decode and encode | Levels 0 (stored) to 9. Stored, fixed and dynamic blocks, whichever is smallest by exact bit count, over a 32 KiB window that persists between calls. The decoder is resumable. Preset dictionaries for raw and zlib streams, multi-member gzip, gzip header fields. |
| LZX | `lzx` | decode only | Windows 2^15 to 2^21, verbatim, aligned-offset and uncompressed blocks, repeat offsets that survive across Cabinet data blocks, and the x86 `E8` call translation. |
| Cabinet writer | `cab::CabBuilder` | encode | Uncompressed and MSZIP folders, several folders, exact CFDATA checksums, UTF-8 name flag. No LZX or Quantum writer. |

Resource bounds are the crate-wide ones: input and output are capped at 64 MiB,
Zstandard windows at 64 MiB, and every decoder takes a caller-supplied output
limit and returns a typed error instead of panicking on malformed input.

Compression ratio and speed are **not** claimed. The encoders are simple
hash-chain parsers with exact block-type selection. A conforming decoder reads
their output; that is the whole claim.

## How the codecs are checked

The expected values never come from the code under test. Three layers:

1. **Round trips and hostile input** (always run). Unit tests and
   `tests/codec_oracles.rs`, `tests/lzx_roundtrip.rs` and `tests/cab_formats.rs`
   round-trip every level, option and window size, then truncate, flip bits in
   and append to the encodings. The LZX decoder is exercised by a test-only
   encoder in `tests/support/lzx_encoder.rs` that is not part of the crate.
2. **Golden vectors** (always run). `tests/golden/manifest.txt` lists 31 inputs
   by generator, codec options and the CRC-32 of the plaintext. The test
   regenerates each input, encodes it, compares the bytes with the committed
   file and decodes the file. `python3 tests/codec_oracles.py check-goldens`
   decodes the same files with libzstd, liblz4 and zlib and compares the CRC-32
   with a second, Python implementation of the generators. After intentionally
   changing an encoder, regenerate with
   `cargo test -p xenora-compress --test codec_oracles regenerate_goldens -- --ignored`
   and check with the Python command.
3. **Live independent oracles** (ignored by default because they need tools).
   Run
   `cargo test -p xenora-compress --test codec_oracles -- --ignored` and
   `cargo test -p xenora-compress --test cab_formats -- --ignored`. The first
   drives `codec_oracles.py` in both directions: bytes made by the `zstd` and
   `lz4` command-line tools and by Python's `zlib` are decoded here, and bytes
   made here are decoded by those tools. The second has `bsdtar` extract
   cabinets made by `CabBuilder` with NONE and MSZIP folders and with LZX
   folders from the test encoder (every window size, mixed verbatim, aligned
   and uncompressed blocks, `E8` translation, three folders), plus a damaged
   stream that must not pass. These tests fail, rather than skip, when a tool
   is missing.

Tool versions on the machine that ran them (2026-12-09): Zstandard CLI 1.6.0,
lz4 1.11.1, CPython zlib 1.2.12, `bsdtar` 3.5.3 with libarchive 3.7.4.

## What the oracle found

Two defects in the existing Zstandard decoder surfaced as soon as an independent
encoder's output was decoded, and are fixed with regression tests:

- `FseTable::build` rejected a valid table when the final symbol landed on a
  position whose successor was a "less than one" cell. RFC 8878 section 4.1.1
  skips those cells, so the walk must step past them before checking that it is
  back at the start.
- A frame whose last block is an empty raw block with no checksum (the way
  libzstd encodes an empty file with `--no-check`) was reported as truncated,
  because the block header was read as four bytes instead of three.

## Limits and unknowns

- Agreement with libzstd, liblz4, zlib and libarchive is the evidence. It is not
  agreement with Windows, the Microsoft Cabinet tools or an Xbox.
- No Microsoft-produced LZX cabinet was available, so the LZX decoder has only
  been run on cabinets made by this repository's own test encoder, which
  libarchive also reads. Obtaining a public, authorized LZX sample is a
  research task; until then LZX is evidence class A on synthetic vectors.
- Quantum (compression type 2) is refused explicitly.
- There is no LZX or Quantum encoder, no multi-volume cabinet support and no
  Zstandard or LZ4 service in `cabinet.dll`; these codecs are used by
  DirectStorage-style streaming and by the tests.
