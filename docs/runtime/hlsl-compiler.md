# Bounded HLSL Shader Model 5 compiler

Xenora includes an original, dependency-light `xenora-hlsl` crate that compiles
a bounded clean-room subset of textual HLSL into Shader Model 5.0 DXBC. The
crate is `#![forbid(unsafe_code)]` and adds no third-party dependency. It uses
`xenora-dxbc` only for the public container builder and shared executable
format; the parser, preprocessor, semantic lowering and instruction selection
are original to Xenora.

This is not a replacement for Microsoft's complete HLSL compiler and it is not
an Xbox shader compiler. The supported target strings are exactly `vs_5_0`,
`ps_5_0` and `cs_5_0`. Other profiles, including geometry, hull, domain and
legacy Shader Model 1-3 targets, are refused before parsing.

## Front end

The bounded preprocessor implements object-like and function-like macros,
macro arguments, `#` stringification, `##` token pasting, `__LINE__`,
`__FILE__`, `#undef`, nested `#if`/`#ifdef`/`#ifndef`/`#elif`/`#else`/`#endif`
with integer constant expressions and `defined`, quoted and angle-bracketed
`#include`, `#pragma pack_matrix(row_major|column_major)`, `#line` and bounded
cycle/depth detection. Includes are resolved through a caller-supplied trait,
not directly through the host filesystem.

The parser and lowering cover the subset exercised by the original fixtures:
scalar/vector/matrix types, structures used as stage inputs and outputs,
constant buffers with 16-byte boundary packing, row/column-major matrix
metadata and fixed arrays whose elements occupy separate 16-byte rows (with
literal-index lowering), texture/sampler/structured-buffer/UAV declarations, `numthreads`,
integer and float arithmetic, constructors, swizzles, scalar-to-vector
promotion, comparisons, assignments, `if`/`else`, `for`, `while`, `do-while`,
`break`, `continue`, `return` at the end of the entry body, `discard`, texture
`Sample`, structured-buffer indexing and a bounded intrinsic set including
`mul`, `dot`, `saturate`, `min`, `max`, `abs`, `sqrt`, `rsqrt`, rounding,
`clamp`, `lerp`, `step`, `length`, `normalize` and compute group barriers.
Case-insensitive system semantic matching accepts the public mixed-case form
`SV_Position` while preserving the source spelling in signatures.

The compiler emits real RDEF, ISGN, OSGN, SHEX and STAT chunks inside a
retail-checksummed DXBC container. The output is parsed again by
`xenora-dxbc` in tests; reflection exposes constant-buffer names, offsets and
sizes, and signatures are used by the bounded D3D11 input-layout and VS/PS
link checks.

Unsupported syntax, type forms, resource methods, user-function calls,
early returns inside control flow, local arrays, dynamically indexed constant-buffer arrays, many matrix/texture operations,
atomics exposed as HLSL intrinsics, derivatives, multiple render targets and
full HLSL overload resolution produce diagnostics or an explicit unsupported
result. The implementation does not attempt bit-for-bit `fxc.exe` parity,
optimization equivalence or complete language conformance. Diagnostics carry
file, line and column information. The malformed/truncated-source regression
corpus returns errors without a panic; that corpus is evidence for those
inputs only, not a proof that every possible byte string is total.

## Guest `d3dcompiler_47.dll` integration

`D3DCompile` and `D3DCompile2` compile guest memory sources after reading a
bounded NUL-terminated `D3D_SHADER_MACRO` table. `D3DCompileFromFile` reads
ASCII/UTF-8 source only inside Xenora's synthetic drive. Passing
`D3D_COMPILE_STANDARD_FILE_INCLUDE` selects the bounded VFS include resolver.
`D3DPreprocess` returns the preprocessed text as an `ID3DBlob`.

A guest `ID3DInclude` pointer is a real COM callback interface. Compilation is
restarted in a bounded fixed point: an unresolved literal include invokes the
guest vtable `Open` method, Xenora copies and validates the returned bytes,
keeps the data alive while nested compilation proceeds and eventually invokes
`Close` in reverse order before returning. Failed opens are not closed;
successful opens with invalid output are closed. Non-literal or macro-dependent
include names remain outside the admitted profile. Pointer, recursion, round
and byte-count limits stop compilation rather than hanging the guest.

On success the code output is a reference-counted `ID3DBlob` containing DXBC.
On HLSL diagnostics the compiler returns `E_FAIL` and, when requested, an
error blob containing readable diagnostic text. Unsupported targets return
`E_NOTIMPL`; invalid inputs return the documented bounded pointer or argument
errors. Compile flags are accepted but advanced optimization/effect/recompile
semantics are not modelled.

## Execution evidence and boundaries

The original PE32+ witness in `fixtures/pe/d3dcompiler-hlsl` is freestanding
and declares the public ABI itself. It:

1. plants `shaders\file.hlsl` and `shaders\common.hlsli` in the synthetic C:
   drive and exercises `D3DPreprocess` and `D3DCompileFromFile`;
2. compiles compute, vertex and pixel shaders from strings with a macro table
   and a guest-authored `ID3DInclude`, counting matched `Open`/`Close` calls;
3. reflects the generated DXBC, including `SV_Position`, matrix size and
   constant offsets, and disassembles it;
4. creates D3D11 compute/vertex/pixel shader objects directly from the fresh
   blobs, dispatches the compute shader and draws an offscreen textured
   triangle;
5. verifies the UAV words and every rendered pixel; and
6. checks syntax diagnostics, bounded circular includes, unsupported `gs_5_0`
   and invalid pointers.

The witness passes locally on the x86-64 interpreter and ARM64 dynamic binary
translator at scheduler quanta 1 and 64. The same witness also passes on one
Apple M1 Max with `MTL_DEBUG_LAYER=1` and `MTL_SHADER_VALIDATION=1`; the loader
first computes the CPU-reference result and compares Metal readback before
committing guest resources. These are synthetic class A results on original
fixtures. They do not establish Microsoft compiler compatibility, arbitrary
D3D11 conformance, Windows behavior, Xbox hardware behavior or commercial-game
support. Independent maintainer acceptance is pending.

Useful verification commands are:

```sh
cargo test --locked -p xenora-hlsl
cargo test --locked -p xenora-loader --test guest_d3dcompiler_hlsl --test guest_d3dcompiler_dxbc
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-loader \
  --features gpu-tests --test guest_d3dcompiler_hlsl -- --test-threads=1
fixtures/pe/d3dcompiler-hlsl/build.sh --check
```

Public format and ABI references are Microsoft's D3DCompiler documentation,
`d3dcompiler.h`, the public tokenized-program format in DirectXShaderCompiler,
and the public DirectX shader reflection headers. No leaked SDK, restricted
console documentation, proprietary shader collection or Windows compiler
binary was used.
