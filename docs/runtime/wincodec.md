# Guest Windows Imaging Component (WIC)

The original `xenora-imaging` crate decodes public image formats on the CPU.
The loader exposes a bounded Windows Imaging Component (WIC) subset through
`windowscodecs.dll` using synthetic guest COM objects on native ARM64 macOS.

This page records the original decoder and bitmap-lock witness. The
[extended pipeline](render2d-dwrite-wic.md) documents GIF/TIFF, encoders,
writable memory-stream and bitmap-transform additions.

## Image decoding

The host crate returns one tightly packed, straight-alpha RGBA8 image (red,
green, blue, alpha, eight bits per component). Inputs are limited to 128 MiB,
images to 8192 pixels per axis and decoded RGBA storage to 64 MiB. Zero
sizes, malformed headers, truncated data and unsupported features return
explicit errors. The crate forbids unsafe Rust. Its PNG decoder calls the
existing `xenora-streaming` boundary for exact-size RFC 1950 streams using
native macOS system zlib. Xenora does not supply a new DEFLATE implementation.
DDS block decoding calls the existing `xenora-texture` kernels.

| Container | Supported subset |
| --- | --- |
| PNG | `IHDR`, `PLTE`, `tRNS`, multiple `IDAT`, `IEND`, chunk CRC-32, all five scanline filters and Adam7. Gray 1/2/4/8/16-bit, RGB 8/16-bit, indexed 1/2/4/8-bit, gray-alpha and RGBA 8/16-bit. Unknown critical chunks are refused. |
| JPEG | 8-bit baseline Huffman DCT, grayscale and YCbCr 4:4:4, 4:2:2 and 4:2:0, 8/16-bit quantization tables, canonical Huffman tables, restart intervals and inverse DCT. Progressive and arithmetic JPEG, RGB and unsupported Adobe color transforms are refused. |
| BMP/DIB | 40-byte `BITMAPINFOHEADER`, V4 and V5 headers, top-down and bottom-up rows, uncompressed indexed 1/4/8-bit and RGB 24/32-bit, bitfields with validated masks and bounded RLE8. |
| DDS | First 2D subresource, legacy DXT1–DXT5 and BC4/BC5, typed DX10 BC1–BC7 and 32-bit RGBA/BGRA. Cubemaps, volumes and arrays are refused. BC6H values saturate to UNORM8; signed BC4/BC5 values clamp to the non-negative range. |

All images are converted to the guest-visible `GUID_WICPixelFormat32bppRGBA`.
Color profile management, EXIF orientation, HDR output, animation, subsequent
DDS mip levels and arbitrary codec plug-ins are outside this implementation.

## Guest COM interfaces

The guest can activate `CLSID_WICImagingFactory` or `CLSID_WICImagingFactory2`
via `CoCreateInstance` in-process, or call
`WICCreateImagingFactory_Proxy` with SDK version `0x0236` or `0x0237`.
`WICConvertBitmapSource` converts supported source objects, returning an added
reference to the original object when the pixel format already matches.

| Interface | Implemented methods beyond `IUnknown` |
| --- | --- |
| `IWICImagingFactory` / `IWICImagingFactory2` | `CreateDecoderFromFilename`, `CreateDecoderFromStream`, `CreateStream`, `CreateFormatConverter`, `CreateBitmapScaler`, `CreateBitmap`, `CreateBitmapFromMemory`, `CreateBitmapFromSource` |
| `IWICStream` | `InitializeFromFilename`, `InitializeFromMemory`, `InitializeFromIStream` for another initialized Xenora stream, read-only `Read`, `Seek`, `Stat` with `STATFLAG_NONAME` |
| `IWICBitmapDecoder` | `GetContainerFormat`, `GetFrameCount` (one), `GetFrame` (index zero) |
| `IWICBitmapFrameDecode` / `IWICBitmapSource` | `GetSize`, `GetPixelFormat`, `GetResolution`, `CopyPixels` |
| `IWICFormatConverter` | Source methods, `Initialize` and `CanConvert` |
| `IWICBitmapScaler` | Source methods and `Initialize` |
| `IWICBitmap` | Source methods and `Lock` |
| `IWICBitmapLock` | `GetSize`, `GetStride`, `GetPixelFormat`, `GetDataPointer` outside the multithreaded apartment |

All other vtable methods return `E_NOTIMPL`. Resolution is fixed at synthetic
96 dots per inch. Metadata is not used to determine resolution. The objects
are process-local, with checked guest pointers, reference counts, up to 1024 object identities over the process lifetime and
a 256 MiB conservatively counted retained logical payload budget. The latter
limits retained data, rather than peak temporary allocations. Final release
drops the payload but retains a tombstone for deterministic stale-pointer
refusal. The filename path is
resolved through the guest virtual file system (VFS) on `C:` or mounted `P:`.
Host paths, relative names, traversal components and UNC paths are refused.
`InitializeFromMemory` copies the caller's bytes into owned storage, and the
stream and decoder operate on snapshots. A supplied preferred-vendor GUID
is validated for readability and otherwise ignored. Decoding consumes the
complete stream contents from the beginning. `Seek` may move past EOF up to
128 MiB, and subsequent reads at that position return zero bytes. Writing streams and callbacks to
arbitrary guest-supplied COM objects remain unsupported.

## Pixel operations and lifetime

Supported conversion GUIDs cover `32bppBGRA`, `32bppRGBA`, `32bppPBGRA`,
`32bppBGR`, `24bppRGB`, `24bppBGR` and `8bppGray`. Premultiplication uses
`(channel * alpha + 127) / 255`; unpremultiplication rounds and clamps, with
zero for fully transparent colors. Gray uses integer weights 299/587/114
and rounding to nearest. Color conversion is limited to these pixel
representations, without palette generation or dithering.

Nearest-neighbor and bilinear scaling use pixel centers, clamped edges and
integer rounding. `WICBitmapInterpolationModeFant` is a bilinear alias in
Xenora. The Windows area-resampling Fant algorithm and cubic interpolation
are not implemented.

`CopyPixels` accepts a null rectangle for the full source, or an entirely
in-bounds nonempty rectangle. It validates stride, buffer size and guest
writability before row copies, leaving padding bytes untouched. An invalid
rectangle or stride returns `E_INVALIDARG`, insufficient capacity returns
`WINCODEC_ERR_INSUFFICIENTBUFFER`, and unsupported pixel formats return
`WINCODEC_ERR_UNSUPPORTEDPIXELFORMAT`. Invalid images and truncated headers
return `WINCODEC_ERR_BADIMAGE` and `WINCODEC_ERR_BADHEADER` respectively.

Bitmap locks give the guest a packed rectangular staging buffer and retain a
reference to the parent bitmap. Multiple read locks are allowed; a write lock
excludes all other locks and pixel copying. Releasing the final lock reference
writes back the region for a write lock, frees the guest staging allocation and
releases the parent. If unreadable guest staging prevents writeback, cleanup still
completes and the host reports the failed writeback. Released object identities are refused by the dispatch
registry.

## Reproduction and scope

Python standard-library generators under [`fixtures/imaging`](../../fixtures/imaging)
produce original encoded images, including Adam7 PNG and restarted baseline
JPEG, plus BMP bitfield/RLE8 and DDS vectors. The focused Rust tests compare
reference pixels, exercise conversions and scaling, and stress truncated and
single-bit-mutated inputs. The focused imaging and streaming suites passed
locally. The original PE32+ witness exercises the registered COM handlers through
the x86-64 interpreter and ARM64 dynamic binary translator (DBT) at scheduler
quanta 1 and 64. Local tests passed for all four formats via both filename
and memory streams, with an additional read-only package-drive PNG, checking decoded pixels and all pixels of four presented
8-by-8 frames with alternating RGBA8 and BGRA8 descriptors. The witness
feeds decoded pixels through the existing software graphics draw path into
the DXGI swapchain surface before `Present`. This is Class A local
synthetic evidence. Independent runtime rerun and maintainer acceptance
remain pending.

```sh
cargo test --locked -p xenora-imaging -p xenora-streaming
cargo test --locked -p xenora-loader --test guest_wincodec --test dxgi_swapchain_present
```

This is a synthetic public Windows ABI subset. Windows behavior comparison,
Xbox hardware agreement, native GPU imaging and game execution remain
unsupported. Independent maintainer acceptance remains pending.

## Public references

- [Microsoft Windows Imaging Component overview](https://learn.microsoft.com/en-us/windows/win32/wic/-wic-about-windows-imaging-codec)
- [Microsoft IWICImagingFactory](https://learn.microsoft.com/en-us/windows/win32/api/wincodec/nn-wincodec-iwicimagingfactory)
- [Microsoft IWICBitmapSource::CopyPixels](https://learn.microsoft.com/en-us/windows/win32/api/wincodec/nf-wincodec-iwicbitmapsource-copypixels)
- [Microsoft WIC native pixel formats](https://learn.microsoft.com/en-us/windows/win32/wic/-wic-codec-native-pixel-formats)
- [PNG specification (ISO/IEC 15948)](https://www.w3.org/TR/PNG/)
- [RFC 1950 zlib stream format](https://www.rfc-editor.org/rfc/rfc1950) and [RFC 1951 DEFLATE](https://www.rfc-editor.org/rfc/rfc1951)
- [ITU-T T.81 JPEG specification](https://www.itu.int/rec/T-REC-T.81)
- [Microsoft bitmap compression](https://learn.microsoft.com/en-us/windows/win32/gdi/bitmap-compression) and [BITMAPV5HEADER](https://learn.microsoft.com/en-us/windows/win32/api/wingdi/ns-wingdi-bitmapv5header)
- [Microsoft DDS reference](https://learn.microsoft.com/en-us/windows/win32/direct3ddds/dx-graphics-dds-reference)
