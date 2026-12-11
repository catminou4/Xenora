# Extended Direct2D, DirectWrite and WIC pipeline

Xenora extends the original guest [Direct2D and DirectWrite](d2d-dwrite.md)
and [Windows Imaging Component (WIC)](wincodec.md) subsets with CPU-side
vector geometry, font shaping and image processing. The implementation is
original safe Rust using public format and interface descriptions. It uses
the existing virtual file system, Win64 COM dispatch and DXGI presentation
bridge. There are no new Cargo dependencies.

## Vector geometry and rendering

- `ID2D1GeometrySink` accepts quadratic Béziers and elliptical arcs in
  endpoint form, including axis rotation, sweep direction, large arcs and
  radius correction. Curves are adaptively flattened using the engine's
  0.25-unit object-space tolerance and bounded subdivision. Explicit guest
  tolerances below 0.25 are refused. Transforming a flattened path does
  not recompute the original curves, so very large transforms can magnify
  geometric error.
- Geometry combine decomposes flattened polygons into sweep bands at
  vertices and proper intersections, applies the alternate or nonzero
  winding rule to each selected interval, and reconstructs closed boundaries.
  It supports union, intersection, exclusive-or and exclusion, including
  concave inputs, holes and coincident edges within a fixed numerical
  tolerance. Area, length, point containment, stroke contours, outline,
  simplification to lines and tessellation use the same bounded model.
  The implementation uses finite floating-point arithmetic with an absolute
  epsilon and a 2,048-edge input budget. Stroke widening is computed in
  local space before applying a world transform. Hollow figures are
  excluded from the new fill queries and included for strokes. The
  earlier `FillGeometry` behavior for hollow figures is retained for
  compatibility with the original witness.
- Radial brushes solve the ray/ellipse intersection from the offset gradient
  origin. Bitmap brushes sample nearest-neighbor or bilinear pixels using
  independent clamp, wrap or mirror addressing and the inverse brush
  transform. Brush colors are composited in premultiplied space.
- The canvas supports up to eight nested layers with geometric coverage,
  opacity brushes (including bitmaps), scalar opacity, separable Gaussian
  blur (sigma up to 16) and Source-Over or Source-Copy composition. The
  public Direct2D layer entry points expose masks and opacity with Source-Over.
  Blur and Source-Copy are canvas operations. Layer antialiasing is limited
  to the per-primitive mode and nondefault layer options are refused. D2D1 effect interfaces remain
  outside this subset. An imbalanced layer stack fails `EndDraw`.
- Direct2D can import Xenora WIC bitmap sources, create a render target on
  a mutable WIC bitmap, retain the target bitmap for the render target's
  lifetime and commit the rendered RGBA pixels using `EndDraw`.
  A DXGI-surface target continues to commit the frame using the existing
  graphics bridge. The rendering itself is CPU-side; native Metal performs
  the subsequent headless presentation and readback.

Canvas and bitmap-brush dimensions are bounded by 512 pixels per axis.
The existing object and raster limits also apply. Custom graphics drivers,
GDI interop, arbitrary external COM sinks and Direct2D effects are outside
this implementation.

## OpenType and DirectWrite

The sfnt parser reads bounded `ScriptList`, `FeatureList` and `LookupList`
structures alongside the existing TrueType tables. Supported operations are
GSUB SingleSubst and LigatureSubst (types 1 and 4), and GPOS SinglePos and
PairPos (types 1 and 2, including direct and class-based pairs). It selects
supported default language-system features, applies ligature substitutions,
and adds eligible legacy `kern` adjustments. Original synthetic font glyphs
include `fi`, `fl`, `ffi`, two Hebrew characters and a `To` class pair.

The text analyzer classifies a bounded subset of Latin, Han, kana, Hebrew,
Arabic, numeric and common characters, resolves implicit bidirectional
levels and reorders runs. `IDWriteFactory::CreateTextAnalyzer` exposes
`AnalyzeScript`, `AnalyzeBidi`, `GetGlyphs` and `GetGlyphPlacements`.
Analysis calls the guest's supplied source and sink through the existing
resumable callback dispatch. Layout selects a session fallback font when
the primary face has no glyph and tracks the resulting clusters and advances.

The subset does not implement full Unicode bidirectional property tables,
explicit embeddings/isolates, bracket pairing, contextual Arabic shaping,
complex scripts, arbitrary OpenType lookup types or flags, explicit feature
ranges, variation/device adjustments, vertical shaping, ClearType or CFF.
Script identifiers are local opaque values. The supported operations are
horizontal and unhinted.

## Image codecs and transformations

| Format | Decoding extension | Encoding extension |
| --- | --- | --- |
| GIF87a/89a | Bounded 2–12-bit LZW, global/local palettes, interlacing, transparency and composed frames with disposal modes 0–3 | GIF89a single indexed frame, LZW dictionary and palette of at most 256 colors |
| TIFF 6.0 | Little/big endian IFDs, cycle detection, 8-bit chunky gray/RGB/RGBA, uncompressed, PackBits and zlib Deflate, strips and tiles, horizontal predictor for Deflate | Outside the subset |
| PNG | Existing decoder | RGBA8, adaptive scanline filtering, CRC-32 and stored DEFLATE blocks |
| BMP | Existing decoder | 24-bit BGR and 32-bit alpha bitfields, top-down/bottom-up rows |
| JPEG | Existing baseline decoder | Baseline 8-bit YCbCr, 4:4:4 and optional 4:2:0, canonical Huffman coding, quality 1–100 in the Rust API |

GIF encoding preserves opaque images with at most 256 exact RGB colors;
larger palettes use bounded quantization and alpha uses binary transparency.
JPEG discards alpha. TIFF orientation variants, planar layouts, unsupported
sample depths and compression modes return errors. The TIFF Deflate path
reuses the project's existing bounded native system zlib decoder. The
image allocation limits remain 128 MiB encoded, 64 MiB decoded and 8,192
pixels per axis. Retained GIF frames are subject to an aggregate decoded
budget and a 1,024-frame limit.

Nearest-neighbor, bilinear, Catmull-Rom cubic and area-weighted Fant scaling
are available over straight-alpha RGBA8, as are in-bounds cropping and
right-angle rotation/flip. Fant uses the explicit area-integration model
of Xenora. These arithmetic and rounding conventions have not been compared
against Windows.

The WIC COM factory adds bitmap clipper, flip rotator and encoder objects.
Decoders expose multiple composed frames. An encoder initializes with a
writable guest-memory `IWICStream`, creates one frame, negotiates a supported
pixel format, accepts `WritePixels` or `WriteSource`, commits the frame and
then commits encoded bytes from position zero within the caller's stream
capacity. Direct memory-stream reads use owned snapshots and writes update
the caller-owned backing bytes, so external changes to the buffer are not
observed. Filename
streams remain read-only snapshots of the synthetic file system. COM encoding
uses the default quality of 90 for JPEG. Arbitrary property-bag options,
multiple encoded frames, TIFF encoding and arbitrary guest COM streams
remain outside this implementation.

## Verification

The clean-room witness in `fixtures/pe/d2d-dwrite-wic-pipeline/` builds
with native ARM64 Clang/LLD and uses the public COM vtable layouts. It opens
an interlaced two-frame GIF and a big-endian PackBits TIFF from `C:`, scales,
rotates and clips the sources, computes an exclusive-or geometry and a
widened contour, analyzes mixed-direction text and verifies the `fi` ligature
and `To` class pair. It renders the scene with a radial gradient in a masked
layer and a repeating bitmap brush, then draws shaped text. The scene is
rendered into both a DXGI back buffer and a WIC bitmap. The bitmap is encoded
as PNG and JPEG in a guest-memory stream and decoded again. PNG is checked
byte-exactly and JPEG must exceed 24 dB peak signal-to-noise ratio. The PNG
round-trip pixels are exported through the synthetic file system and
compared with every presented RGBA8 byte.

The Rust harness checks independent clear, hole, rotated tile, gradient and
text regions, plus exact parity across CPU engines and scheduler quanta.
Negative paths cover malformed GIF LZW, a cyclic TIFF directory, invalid
encoder state, unsupported property options, nonzero stream cursor, degenerate
geometry, boolean edge budget, hollow fill queries, invalid tessellation
sink input, WIC target type and lifetime, and layer-stack imbalance. The geometry and image tests also
exercise deterministic malformed inputs and independent Python oracles.

```sh
cargo test --locked -p xenora-render2d -p xenora-imaging
cargo test --locked -p xenora-loader --test guest_d2d_dwrite_wic --test guest_d2d_dwrite --test guest_wincodec
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-loader --features gpu-tests --test guest_d2d_dwrite_wic --test guest_d2d_dwrite -- --test-threads=1
python3 fixtures/fonts/generate_synthetic_ttf.py --check
fixtures/pe/d2d-dwrite-wic-pipeline/build.sh --check
```

Local results on Apple M1 Max running macOS 27.2.1 on ARM64:

- All 37 `xenora-render2d` and 17 `xenora-imaging` tests passed. Deterministic
  tests exercised 8,192 geometry inputs, 16,384 corrupt OpenType tables and
  8,192 malformed image inputs. The checked-in Python vectors reproduced.
- Pillow independently decoded the Rust-produced PNG, BMP and GIF controls
  bit-exactly, including a GIF dictionary-growth case. A quality-90 smooth
  16x16 JPEG control measured 48.750 dB in 4:4:4 and 43.950 dB in 4:2:0.
- Four focused CPU integration tests passed, including the original two
  Direct2D/DirectWrite tests and original WIC witness. The new pipeline
  passed all four interpreter/DBT quantum combinations.
- The GPU-feature suite passed five tests, including two actual native
  Metal presentation tests with API and GPU validation enabled. The new
  native presentation matched all 16,384 logical frame bytes against the
  CPU result and lossless WIC round-trip.

Two independent static reviews identified issues in the stroke transform
order, hollow figure queries, layer and tessellation validation and encoder
state. The fixes were included before the final local tests. Independent
runtime reruns and maintainer acceptance remain pending.

The scope is original synthetic content on Apple Silicon. Independent
maintainer acceptance, Windows comparison, Xbox hardware verification and
commercial game execution remain unestablished.

## Public references

- [Microsoft Direct2D geometries overview](https://learn.microsoft.com/en-us/windows/win32/direct2d/direct2d-geometries-overview)
- [SVG arc implementation notes](https://www.w3.org/TR/SVG/implnote.html#ArcImplementationNotes)
- [Microsoft Direct2D brushes](https://learn.microsoft.com/en-us/windows/win32/direct2d/direct2d-brushes-overview)
- [Microsoft OpenType GSUB](https://learn.microsoft.com/en-us/typography/opentype/spec/gsub) and [GPOS](https://learn.microsoft.com/en-us/typography/opentype/spec/gpos)
- [Unicode Bidirectional Algorithm, UAX #9](https://unicode.org/reports/tr9/)
- [Microsoft DirectWrite text analyzer](https://learn.microsoft.com/en-us/windows/win32/api/dwrite/nn-dwrite-idwritetextanalyzer)
- [Microsoft WIC encoders](https://learn.microsoft.com/en-us/windows/win32/wic/-wic-creating-encoder)
- [GIF89a](https://www.w3.org/Graphics/GIF/spec-gif89a.txt), [TIFF 6.0](https://www.itu.int/itudoc/itu-t/com16/tiff-fx/docs/tiff6.pdf), [PNG](https://www.w3.org/TR/PNG/), [JPEG T.81](https://www.itu.int/rec/T-REC-T.81)
