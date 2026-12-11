# Engineering progress

Xenora is an experimental research project. Verified work is restricted to
independently authored synthetic programs and shaders; commercial game
execution and authentic Xbox startup are unsupported. Progress is measured by
reproducible tests, not by estimated game compatibility percentages.

## Reading the progress graphic

- **Decoded forms** counts rows marked decoded in the [status registry](status.toml), out of all rows in that reviewed gfx1030 instruction inventory.
- **Accepted Metal forms** counts rows with accepted native fixture readback, over the same inventory. See the [form-by-form results](shaders/instruction-coverage.md) and [implementation checkpoint](testing/phase-02-baseline.md#implementation-checkpoint) for class A evidence from Apple M5.

- Address waits now serialize comparison and parking against same-address wake publication, closing the local lost-wakeup race; broader cross-core x86 memory-order certification remains separately bounded.

## Feature status

<!-- status:features:start -->
| Feature | Target | Implementation | Correctness | Hardware | Evidence | Limits |
| --- | --- | --- | --- | --- | --- | --- |
| native-compute | arm64 macOS | implemented | initial-native-suite-passed | verified on Apple M5 | A | Trusted MSL with bounded word buffers and an original native offscreen rendering test on Apple M5. |
| synthetic-gfx1030 | gfx1030 Wave32 | three-fixture-demo-implemented | three-way-output-passed | verified on Apple M5 | A, B | Synthetic memory contract, statically resolved forward control flow, exact positive normal FP32 only. |
| guest-compute-dispatch | gfx1030 Wave32, ARM64 macOS, synthetic PE32+ x86-64 guest | implemented | synthetic-guest-parity-passed | verified on Apple M1 Max | A | 32–256 threads in multiples of 32, 256 groups, 65,536 threads per dispatch, 256 KiB per buffer and one uniform CBV-driven countdown. Synthetic integer subset. Tested on one Apple M1 Max with Metal validation, maintainer acceptance pending. Game execution unsupported. Xbox ABI and other GPUs unverified. |
| guest-graphics-path | arm64 macOS | implemented | guest-frame-readback-passed | verified on Apple M4 and Apple M1 Max | A | One instance per authored textured or indexed draw (a flat non-indexed draw of any positive instance count draws the image of one instance; zero instances draw nothing), a float4 position per vertex at the bound stride plus an optional float4 texture coordinate for a textured draw, R8G8B8A8 render targets and textures of at most 512 by 512 pixels, a point sampler with clamp addressing, and synchronous draw execution and readback. Flat, textured and indexed draws are triangle lists. The legacy translated-RDNA2 path supports one root b0 constant buffer and indexed multi-triangle draws with D32 depth test/write; the original 512 by 512 scene has exact reference and Metal validation on M1 Max. See translated-graphics-attachments and translated-instancing-sampling-indirect for extended translated draws on M1 Max. Upload/readback heaps and render target views remain outside this ABI. |
| translated-graphics-attachments | arm64 macOS and synthetic gfx1030 | implemented | guest-attachment-readback-passed | verified on Apple M1 Max | A | Bounded indexed triangle lists and translated synthetic shaders. The original 4 by 3 PE fixture has exact color, depth and stencil readback through both CPU execution engines on the software reference and native Metal on Apple M1 Max. The original attachment witness uses one RGBA8 point-clamp texture. The translated instancing and sampling extension is recorded separately. Independent acceptance, Xbox and game execution remain unverified. |
| translated-instancing-sampling-indirect | arm64 macOS, synthetic gfx1030 and x86-64 PE32+ guest | implemented | guest-cpu-metal-parity-passed | verified on Apple M1 Max | A | Synthetic ABI, 512x512 guest targets/textures, 1-8 mips, 1,024 vertices/instances, 4,096 indices, 65,536 index-instance pairs per draw and 64 records/262,144 pairs per indirect batch. Exact point/BC1 and one-LSB filtered RGB comparison in original fixtures. Canonical BC1 expansion handles measured native interpolation differences. Explicit synthetic derivative LOD rule, no implicit derivative generation, generalized edge precision, GPU-native indirect command submission, game execution or Xbox verification. Maintainer acceptance pending. |
| guest-d2d-dwrite | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | synthetic-presented-frame-witness-passed | verified on Apple M1 Max | A | Original witness covers a 128x96 frame, basic font layout, cubic paths and linear gradients with CPU rasterization and native Metal presentation. Canvas extents are bounded at 512 pixels per axis. See guest-d2d-dwrite-wic for extended geometry, shaping and bitmap interop. Independent acceptance pending. Game execution, Windows and Xbox comparison remain unsupported. |
| translated-shadow-multipass | arm64 macOS, synthetic gfx1030 and x86-64 PE32+ guest | implemented | guest-cpu-metal-parity-passed | verified on Apple M1 Max | A | Synthetic 8x8 known-answer PE; report matched all 1,856 bytes on both reference CPU engines and native Metal. Four logical slots per stage, 16 array layers, eight mips, terminal discard only, synthetic cube direction vectors, implicit comparison sampling restricted to one mip and matching min/mag filters. General geometry precision, asynchronous synchronization, game execution, Xbox verification and independent acceptance remain unestablished. |
| guest-wic | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable | A | Original four-format single-frame witness. 128 MiB encoded, 64 MiB decoded, dimensions at most 8192 per axis, fixed 96 DPI and no arbitrary codec plug-ins or progressive JPEG. See guest-d2d-dwrite-wic for encoding, multi-frame decoding and transform extensions. Windows/Xbox comparison and game execution remain unsupported. Independent runtime rerun and maintainer acceptance pending. |
| guest-d2d-dwrite-wic | arm64 macOS, original PE32+ x86-64 guest | implemented | synthetic-pipeline-and-presentation-passed | verified on Apple M1 Max | A | Local 64x64 synthetic witness; bit-exact PNG/presentation parity on interpreter and ARM64 DBT at quanta 1 and 64 and native Metal at quantum 64. JPEG round-trip PSNR >24 dB. Fixed object-space flattening, 2,048 boolean edges, 512-pixel canvas, eight layers, partial OpenType/Unicode, single-frame encoding and snapshot-backed memory streams. GPU rasterization, Windows/Xbox equivalence and commercial game execution unestablished. Independent static review performed; independent runtime and maintainer acceptance pending. |
| guest-dxgi-swapchain | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | synthetic-six-image-witness-passed | verified on Apple M1 Max | A | Two or three buffers, up to 512 by 512 pixels for the original graphics queue path and 2048 by 2048 for D3D11, logical RGBA8 surface aliases for RGBA8 and BGRA8 declarations, synthetic display modes/timing and waitable credits, bounded dirty-region composition and explicit capture history. Exact six-frame CPU and native Metal readback passed locally, with Metal API and shader validation. Independent acceptance pending. Game execution, Windows and Xbox comparison remain unsupported. |
| guest-frame-pipeline | arm64 macOS | implemented | guest-scene-readback-passed | verified on Apple M1 Max | A | A synthetic ABI, not Direct3D 12, with three authored programs instead of translated console shaders; triangle lists, one colour target, a bounded stencil subset, D24S8 depth kept as float, targets up to 1920 by 1080, textures up to 2048 by 2048, 128 MiB per context and eight pending submissions. No game or Xbox execution. |
| guest-raytracing | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | synthetic-guest-parity-passed | verified on Apple M1 Max | A | 64 BLAS, 16 TLAS, 64 MiB live structure budget, 1,024 instances, 65,536 rays per batch, synchronous operations. Local unambiguous-scene evidence on one Apple M1 Max with Metal API/shader validation, maintainer acceptance pending. Game execution unsupported. DXR and Xbox compatibility unverified. |
| guest-cpp-path | arm64 macOS | implemented | guest-cpp-program-passed | not-applicable | A | The hosted program uses the Itanium C++ ABI guard services for thread-safe function-local statics. That program itself is built with -fno-exceptions and -fno-rtti; Microsoft FH4 exception witnesses are covered separately and remain bounded. One worker thread, one guest at a time under the deterministic cooperative scheduler, and a bounded command-line and file environment. |
| guest-exception-memory | arm64 macOS | implemented | guest-veh-pageguard-passed | not-applicable | A | Synthetic bounded vectored-handler chains and guard pages on one local host. No debugger, Windows Error Reporting, Windows comparison, Xbox execution or commercial-title compatibility; PAGE_EXECUTE_WRITECOPY remains unsupported. Independent acceptance remains pending. |
| guest-dbghelp | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable | A | Current synthetic process and calling thread only; export tables, no PDB/DWARF or external symbol sources; flat AMD64 stack addresses, no custom unwind callbacks; up to 256 KiB captured stack and 1 MiB dump, only a writable synthetic C: file handle. Windows/Xbox comparison and commercial game execution unsupported; independent maintainer acceptance pending. |
| guest-audio-path | arm64 macOS | implemented | native-guest-audio-suite-passed | verified on Apple M1 Max | A | Bounded Windows audio interfaces and codecs. Voice and send filters, a built-in volume meter and reverb, and WASAPI event-driven buffering, stream clock, render loopback and synthetic capture are covered by local CPU tests only, outside the native claims of this row, and were not compared with Windows or Xbox audio. No XAPOs implemented by a guest, host microphone capture, exclusive mode, XMA1 decoding, physical waveform measurement or Xbox execution. XMA2 headless evidence is recorded separately. Independent acceptance remains pending. |
| guest-dsound-winmm | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dsp-oracle-and-dual-engine-witness-passed | not-applicable | A | Separate 48 kHz stereo legacy mix, 10 ms DirectSound state boundaries, one synthetic waveform output and input device, synthetic loopback or silence capture, bounded RIFF streams and original DSP approximations. No physical audio, host microphone, Windows/Xbox comparison or commercial game execution. Independent maintainer acceptance remains pending. |
| guest-xma2-audio | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | local-codec-oracle-and-dual-engine-witness-passed | not-applicable | A | Packet-aligned logical extents are limited to 64 MiB and 64 queued physical fragments, with grouped fragment callbacks, bounded decoder seeks and canonical mono/stereo/quad/5.1 source layouts. Unknown transform flags and nonzero codec trim in source voices are refused. Generic WMA Pro frame decoding requires container configuration. Synthetic public-format evidence only; no Windows/Xbox comparison, native device measurement or commercial game compatibility. Independent maintainer acceptance remains pending. |
| guest-winhttp-async | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable | A | Original witness uses cleartext loopback peers. Transfers run on the calling guest thread without worker threads, so a call returns after its I/O and a transfer in progress cannot be cancelled. No progress notifications, proxy, Windows or Xbox comparison or commercial game execution; independent maintainer acceptance pending. |
| guest-winhttp-tls-winsock | arm64 macOS, original PE32+ x86-64 guest | partial | local-dbt-and-interpreter-witness-passed | not-applicable | A | Synthetic localhost WinHTTP peers and process-local Winsock sockets. No certificate-ignore flags, online revocation, external routes, general network-provider behavior, or independent TLS interoperability. Async WinHTTP transfers run on the calling guest thread. Windows and Xbox comparison, game execution and independent maintainer acceptance remain pending. |
| host-streaming | arm64 macOS | implemented | native-gpu-batch-suite-passed | verified on Apple M1 Max | A | Host middleware. The separate guest-dstorage-com row covers the memory-destination COM adapter; this row does not claim an authentic Xbox ABI, GPU-private or texture destination, LZ4-frame/GDeflate GPU decoding, recall of dispatched GPU work or commercial-title evidence. Independent acceptance remains pending. |
| guest-dstorage-com | arm64 macOS | implemented | local-dbt-interpreter-and-metal-witness-passed | not-applicable | A | Public Windows DirectStorage layouts and identifiers only; memory, xenora_graphics.dll and live COM ID3D12Resource buffer/texture-region/multiple-subresources destinations; source types memory and synthetic-VFS file; uncompressed, public GDeflate, RFC 8878 Zstandard, zlib and raw LZ4 block plus LZ4 frame through Xenora custom-format slots; descriptor shape/writable backing validation without a full D3D12 barrier-state or COPY_DEST conformance model; no TILES destination, GPU Zstandard decode, GPU-private destinations, authentic Xbox IDStorage*X ABI, asynchronous worker scheduling, real title assets or commercial-title compatibility. xcrdapi.dll!DStorageGetFactory is an explicit E_NOTIMPL stub. Independent acceptance remains pending. |
| host-media-av | arm64 macOS | implemented | native-hardware-av-sync-passed | verified on Apple M1 Max | A | Original synthetic fixtures; one H.264 video track with optional mono/stereo AAC or PCM at 8–384 kHz, bounded file/index/reorder/audio buffers, per-channel H.264 tolerance of 16, no AAC bit-exactness, network input, real-time guarantee, protected content, Windows or Xbox behavior. Local Apple M1 Max tests passed, with independent acceptance pending. |
| guest-media-foundation-av | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-interpreter-and-metal-witness-passed | verified on Apple M1 Max | A | Public Windows interfaces and guest VFS C:/mounted P: only, 64 MiB input, 128 MiB aggregate byte-stream/decoded cache, one video and optional mono/stereo audio track. No scaling, resampling, guest IStream, asynchronous source reading, network, protected content, physical device timing, Windows/Xbox or game compatibility. Local CPU/Metal witness evidence on one Apple M1 Max; independent acceptance pending. |
| guest-process-ipc | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable |  | Bounded synthetic session with up to 64 concurrent scheduled processes and 1,024 lifetime child launches, one job per member, and no arbitrary executable launch, cross-session global namespace, remote pipes or Windows commit-charge accounting. Original PE32+ witness passed locally at quanta 1 and 64 under both CPU engines. Independent acceptance pending. Xbox and game execution unsupported. |
| guest-cng-aes-pbkdf2 | arm64 macOS | implemented | local-dbt-and-interpreter-witness-passed | not-applicable |  | No CFB block padding, other CFB segment sizes, CCM, chained GCM, HMAC-MD5 PBKDF2, key import/export or algorithm pseudo-handles for these paths. PBKDF2 is bounded to 2^24 iteration-blocks per call. Padding failure status, padded-decrypt size queries and updated IV bytes are not compared with Windows. Cipher round keys and HMAC states are not wiped, and no side-channel claim is made. Independent acceptance remains pending. |
| guest-cng-ncrypt-pkcs12 | ARM64 macOS host, synthetic PE32+ x86-64 guest | implemented | local-core-dbt-and-interpreter-witness-passed | not-applicable | A | RSA 2048/3072, ECDSA/ECDH P-256/P-384 and X25519 agreement with RFC key formats. PFX/CMS profiles bounded; legacy CryptoAPI translation, generic Windows X25519 ECC blob encoding, hardware key storage, actual Windows persistence, constant-time assurance, Windows or Xbox comparison and game execution unsupported or unverified. Independent acceptance pending. |
| guest-threadpool-callbacks | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable |  | Cooperative single-threaded callback execution only. Pool priorities, thread limits and legacy timer execution flags are bounded metadata, callbacks do not run in parallel, overlap themselves or preempt guest code, wait objects poll at scheduler boundaries, and no Windows scheduling, timer-console behavior, Xbox execution or commercial-title compatibility is claimed. Independent acceptance remains pending. |
| guest-tls-x509-sspi | ARM64 macOS, synthetic PE32+ x86-64 guest | implemented | local-core-dbt-and-interpreter-witness-passed | not-applicable | A | Bounded DER, X.509, PKCS#7, PE and SSPI profiles. Original synthetic credentials and peers. Variable-time asymmetric arithmetic, no host trust or external sockets, network revocation, general-purpose TLS library, Windows or Xbox comparison, protected content or game execution. Independent acceptance pending. |
| guest-shell-paths | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable | A | MAX_PATH semantics only for the shlwapi subset; the PathCch flags other than PATHCCH_ALLOW_LONG_PATHS, PATHCCH_DO_NOT_NORMALIZE_SEGMENTS, PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH and PATHCCH_ENSURE_TRAILING_SLASH are accepted and ignored; known folders are a fixed public table for the synthetic profile and no host directory is created. Case folding is ASCII-only, PathIsDirectoryEmpty is deliberately absent, and no Windows or Xbox comparison, real package mount or commercial-title compatibility is claimed. Independent acceptance remains pending. |
| dxbc-sm5-and-guest-reflection | ARM64 macOS, SM5.0 DXBC and original PE32+ x86-64 guest | implemented | local-cpu-metal-and-guest-witness-passed | verified on Apple M1 Max | A | Original synthetic profile and one Apple M1 Max GPU. Bounded compute and raster workloads, limited resource and operator combinations, CPU preflight of concrete inputs, partial legacy metadata and public COM operations. Compiler-specific test parts remain unsupported. HLSL compilation is a separate partial feature; no independent Windows, Xbox or game execution evidence. Maintainer acceptance pending. |
| hlsl-sm5-compiler | ARM64 macOS, textual HLSL SM5 subset and original PE32+ x86-64 guest | partial | local-cpu-metal-and-guest-witness-passed | verified on Apple M1 Max | A | Strict bounded language and D3D11 execution profile, not full HLSL or fxc compatibility. No GS/HS/DS/FX/legacy targets, complete overload resolution, user functions, local arrays, generalized texture/UAV operations, effects or arbitrary pipelines. Witness evidence covers one original synthetic compute dispatch and textured triangle on one Apple M1 Max. Windows, Xbox and game execution unverified; independent maintainer acceptance pending. |
| guest-peb-ntdll-abi | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable | A | Windows 10 22H2 selected public-symbol offsets, bounded closed-world guest modules and local VM operations, synthetic clock/process/system state, UTF-8 ANSI codepage and partial native status mapping. Original multi-image and child witnesses passed at scheduler quanta 1 and 64 on both CPU engines. No Windows comparison, Xbox execution or commercial-title compatibility; independent runtime rerun and maintainer acceptance pending. |
| guest-d3d9-sm3-metal | ARM64 macOS, admitted SM1–SM3 bytecode and original PE32+ x86-64 guest | implemented | local-cpu-metal-guest-witness-passed | verified on Apple M1 Max | A | Original synthetic shaders and one local Apple M1 Max. Limited shader profiles, solid single-sample triangle rasterization, bounded formats and resources, explicit depth quantization using Depth32Float_Stencil8 with Apple GPU family 7 capability check. No full SM1–SM3, HLSL, full Windows precision equivalence, hardware DXVA2 decoding, Xbox or commercial game execution. Independent runtime rerun and maintainer acceptance pending. |
| guest-d3d11-dxbc | ARM64 macOS, SM5.0 DXBC and original PE32+ x86-64 guest | implemented | local-cpu-metal-guest-witness-passed | verified on Apple M1 Max | A | Original synthetic feature-level 11.0 profile with bounded lane-owned UAV dispatch, slots, formats, raster extents and state. D24S8 uses depth32/stencil8 conversion; precision-sensitive results may be refused. No geometry or tessellation shaders, multisample resolve, pixel UAV execution combined with depth/stencil, discard or implicit derivatives, sampled compute combined with hidden counter UAVs, unordered append and concurrent counter operations, physical timestamps or broad game compatibility. Windows, Xbox and game execution unverified, independent maintainer acceptance pending. |
| dxil-sm6 | ARM64 macOS, original SM6.0–6.6 DXIL shaders | partial | local-cpu-metal-witness-passed | verified on Apple M1 Max | A | Original synthetic workloads and one 1,024-triple Fma differential test on one Apple M1 Max with validation enabled. Concrete CPU preflight, uniform entry-block collectives, limited scalar types, resources, mesh topology/payload layouts, one forced-opaque RayQuery object and one single-triangle BLAS/two-instance TLAS witness plus a non-opaque triangle candidate fixture using lane-parity commit/reject control flow in CPU-reference, PE32+ D3D12 execution and native Metal `intersection_query` execution. Alpha-texture decisions, multi-hit/procedural/multi-query/general RayQuery traversal, classic indirect triangle execution is limited to one trusted untextured command, while a correctness-gated local benchmark compares tiny indexed-direct/classic-indirect/mesh-direct host-synchronous witnesses; indirect mesh execution on capable hardware, broader D3D12 pipeline/resource coverage and production automatic native D3D12 execution (native COM evidence is limited to gpu-tests-injected bounded direct/bindless mesh witnesses, including PE32+ native indirect-argument compute generation, native forced-opaque/non-opaque RayQuery compute and positive indirect/direct mesh rasterization with CPU-reference indirect expansion), arbitrary LLVM/SM6 shaders, DXC acceptance, Windows, Xbox and game execution remain unsupported or unverified. Independent runtime rerun and maintainer acceptance pending. |
| xbox-execution | Xbox Series X\|S | unsupported | untested | unverified | U | Game execution, proprietary guest containers and full guest execution-mask divergence are unsupported. The console launch ABI is unknown. |
| guest-gdi32-paint | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable | A | 4,096 objects, 64 saved states per context, 32 Mi pixels aggregate backing storage and 64 MiB mapped DIB bytes. Synthetic display, paint, edge rasterization and font model. No desktop composition, native presentation, complex shaping, section-backed DIBs, full Win32 flags, Windows or Xbox comparison or game execution. Independent maintainer acceptance pending. |
| guest-winrt-system | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable | A | 4,096 live system objects, 16 MiB JSON/stream buffers, 128 JSON nesting, typed collection combinations and cooperative LoadAsync/Gamepad event delivery. Legacy Buffer fixture IID compatibility profile alongside public SDK views. No Windows or Xbox runtime comparison, cross-apartment marshaling, real games or independent maintainer acceptance. |
| guest-oleaut32-safearray | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | local-registry-and-witness-passed | not-applicable | A | 4096 live descriptors, 16 dimensions and 16 MiB of element storage per array; VT_RECORD, VT_UNKNOWN, VT_DISPATCH, VT_DECIMAL, VT_EMPTY and VT_NULL elements, zero-element creation, foreign descriptors and array coercion in VariantChangeType are refused with documented results. SafeArrayRedim publishes a new pvData, so a guest must re-read it. The rgIndices order follows the published reference without a Windows runtime oracle. All evidence is local synthetic guest execution on Apple Silicon: no Windows or Xbox comparison, no commercial-title compatibility, and independent acceptance remains pending. |
| guest-ole32-cfb-storage | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable on not-applicable | A | CPU-only synthetic witness. Process-local compacting storage. OLE property sets, distributed locks, COM/RPC marshaling, stream region locking, asynchronous storage and multi-process sharing remain outside the model. Windows/Xbox comparison, games and independent acceptance are not claimed. |
| guest-cabinet-compress | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable on not-applicable | A | CPU-only synthetic witness. LZMS is licensed vendored pure Rust rather than clean-room MS-XCA work because public MS-XCA does not specify it. The Compression API MSZIP compressor writes stored blocks. This row covers the Compression API and the null-routine FDI reader; FDI and FCI with real guest callbacks are the guest-cabinet-fci-fdi row. Compression ratio, Windows/Xbox comparison, games and independent acceptance are not claimed. |
| guest-cabinet-fci-fdi | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable on not-applicable | A | CPU-only synthetic witness on one machine. The fci.h and fdi.h layouts are the author's reading of the public headers and were not compiled against the Windows SDK. Single-cabinet sets only (a CCAB cabinet number above 1 is refused), no reserve bytes, no Quantum or LZX writing, no encrypted cabinets, FCI refuses a cabinet larger than CCAB.cb instead of splitting it. Windows call ordering and the Windows header cabinet number are unknown. No Windows or Xbox comparison, game execution or independent acceptance is claimed. |
| guest-hid-setupapi-dinput8 | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | local-hid-oracle-and-dual-engine-witness-passed | not-applicable | A | Synthetic GameInput snapshots, boot keyboard runtime profile and standalone NKRO descriptor, bounded HID and DirectInput contracts, process-owned handles and immediate overlapped completion, service-driven force feedback on mirrored vibration-capable slots. No physical device discovery or Windows comparison, Xbox hardware or game execution. Independent runtime and maintainer acceptance pending. |
| guest-propsys-property-store | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | local-registry-and-witness-passed | not-applicable | A | 4096 properties and 16 MiB of payload per store; VT_ARRAY, VT_BYREF, interface-valued types, VT_VARIANT vectors, VT_BLOB to IStream, empty-vector conversion to SAFEARRAY, non-default PropVariantChangeType flags, GUID and blob comparison, locale collation, PSGetNameFromPropertyKey, the property schema and PSCreatePropertyStoreFromPropertySetStorage stop the guest or are absent. The serialized buffer layout, DISP_E_* codes for refused conversions, rounding and text forms are Xenora policy without a Windows oracle. All evidence is local synthetic guest execution; independent acceptance is pending. |
| guest-psapi-toolhelp32 | arm64 macOS, synthetic PE32+ x86-64 guest | implemented | local-registry-and-dual-engine-witness-passed | not-applicable | A | One guest process plus synthetic children, x64 structures only, 1024 captured threads, 256 modules and 256 heaps, a 4096-page working-set walk, and empty device-driver and page-file lists. Memory counters are derived from GuestMemory rather than host resident memory, page faults are zero, and the synthetic device paths and page size are Xenora policy. All evidence is local synthetic guest execution on Apple Silicon at scheduler quanta 1 and 64 and on the x86-64 interpreter; no Windows or Xbox comparison, commercial-title compatibility or game execution is claimed, and independent maintainer acceptance is pending. |
| guest-security-sddl | arm64 macOS, synthetic Win64 guest ABI | partial | local-core-and-guest-witness-passed | not-applicable | A | One synthetic machine with descriptor metadata for regular VFS files, registry keys and supported waitable objects. HKLM remains immutable. Full open-time ACL enforcement, host ACLs and accounts, complete typed access evaluation and inheritance, LUA_TOKEN, TokenAccessInformation, conditional and resource ACEs, and network authentication remain unsupported. The guest has local SID context only. Maintainer acceptance remains pending. |
| guest-nls-timezone | arm64 macOS, original PE32+ x86-64 guest | implemented | local-dbt-and-interpreter-witness-passed | not-applicable | A | Representative five-zone and eight-locale catalogues, not the Windows NLS database or the IANA timezone database. No host regional setting, host timezone or host Unicode API is read. User overrides, alternate calendars, right-to-left layout, latitude/longitude geolocation fields, full linguistic collation and Windows sort-key bytes are not modelled, and normalization and case mapping cover a bounded repertoire. All evidence is local synthetic guest execution on Apple Silicon; no Windows or Xbox comparison, commercial-title compatibility or independent acceptance is claimed. |
| guest-rpcrt4-ndr | arm64 macOS, original PE32+ x86-64 guest | partial | local-dbt-and-interpreter-witness-passed | not-applicable | A | Only process-local ncalrpc invocation and bounded memory serialization. NDR64 is little-endian. Cross-parameter full-pointer aliases, cyclic native traversal, arbitrary recursive metadata, ambiguous repeated pointer layouts, expression padding/address arithmetic, unadmitted MIDL procedure forms and context rundown remain outside the profile. The DCE ES NDR64 procedure envelope is a Xenora extension. No remote transport, SSPI authentication, ORPC/DCOM, Windows runtime, Xbox hardware or game execution evidence. Independent runtime and maintainer acceptance pending. |
<!-- status:features:end -->

## Public DXIL Shader Model 6 profile

The standalone [DXIL reader and compiler](shaders/dxil-sm6.md) has original
synthetic Shader Model 6 workloads with exact CPU, analytic and native Metal
readback on Apple M1 Max with validation enabled (Class A), including 32
binary64 Fma known-answer triples and 1,024 deterministic differential triples.
The bounded mesh/bindless/DXR research profile additionally executes one
synthetic amplification/mesh/pixel pipeline, dynamic bindless texture/sampler
selection, one forced-opaque RayQuery BLAS/TLAS closest-hit witness and one
lane-conditional non-opaque triangle-candidate witness with exact native/CPU
comparison. The executable subset remains narrow, with concrete CPU preflight,
wave32 collectives, bounded mesh topology and payload layout, RGBA8 bindless
textures, and single-triangle synthetic acceleration structures. D3D12
integration is limited to the bounded CPU-reference service and
gpu-tests-injected native indirect-argument/RayQuery compute and mesh rasterization;
production automatic backend selection does not exist. Multi-hit/procedural/
multi-query/general RayQuery traversal, indirect mesh execution on capable
hardware, general Shader Model 6 compatibility, Xbox execution and independent
runtime acceptance remain unestablished.

## Guest process sessions and named IPC

The [synthetic session runtime](runtime/session-ipc.md) extends same-image
child creation with separate guest address spaces, deterministic process turns,
shared named waitable objects and memory sections, local named pipes and job
objects with assignment, accounting, memory and active-process limits.
Termination and endpoint cleanup connect process exit to pipe errors and EOF.
The original PE32+ witness passed locally under both execution engines at
quanta 1 and 64, including a CRT `P_NOWAIT` producer/consumer pipeline and
job memory caps. Independent acceptance is pending.

## Guest vectored exceptions and guard pages

Win32 vectored exception and continue handlers are process-local runtime
services with bounded chains, documented insertion order, removal during
dispatch and mutated-`CONTEXT` continuation under both the ARM64 DBT and the
x86-64 interpreter. `PAGE_GUARD` is now part of the virtual-memory protection
model: the first read, write or execute access disarms one 4 KiB page, raises
`STATUS_GUARD_PAGE_VIOLATION` before the access retires, and can be re-armed
with `VirtualProtect`; `VirtualQuery` exposes the bit while it is armed. An
original freestanding PE32+ witness covers ordering, removal, continue
handlers, divide-by-zero and access-violation records, breakpoint and illegal
instruction continuation, nested exceptions inside a vectored handler, guard
write/read/execute one-shot behavior, re-arming, negative
`PAGE_NOACCESS | PAGE_GUARD`, and vectored-before-SEH ordering. Direct runtime
tests cover vectored dispatch without a function table and refusal of an
unfetchable mutated RIP. This remains synthetic local verification:
`PAGE_EXECUTE_WRITECOPY`, debuggers, Windows Error Reporting and Windows/Xbox
comparison are outside the claim.

## Guest threadpool callbacks and cleanup groups

The Win32 threadpool model now includes bounded pool handles and metadata,
strict `TP_CALLBACK_ENVIRON_V3` memory validation, cleanup groups, simple
submissions, timer and wait extension forms, transient callback instances and
return finalizers for events, mutexes, semaphores, critical sections and
runtime-loaded libraries. Cleanup-group close waits for running or outstanding
members, optionally cancels callbacks that have not started, invokes cleanup
destructor callbacks for current explicit members and canceled pending simple
submissions, and releases member objects before returning; the `Ex` forms
report documented pending-callback recall results. Disassociation releases
object-level waits without ending the callback's cleanup-group association.
Ready callbacks
advance at explicit threadpool waits and at cooperative service wait/yield
boundaries, so a callback can signal an event that the submitting thread is
already waiting on; timer and finite wait deadlines participate in scheduler
wakeups. Timer drains also regard an already running callback as outstanding,
cleanup-group close waits carry exact group targets, and completion updates
publish scheduler reevaluation for parallel workers. An original PE32+ witness
passes locally on the ARM64 DBT at quanta 1 and 64 and on the x86-64 interpreter. This remains a synthetic cooperative
model: callbacks do not execute in parallel or preempt guest code, pool thread
limits do not create host workers, wait objects poll at scheduler boundaries,
and no Windows or Xbox scheduling fidelity is claimed. Independent acceptance
is pending.

## Legacy guest timer queues

The legacy timer-queue services now have distinct bounded queue and timer
handles rather than aliases of the modern threadpool objects. Runtime coverage
pins the `WAITORTIMERCALLBACK` argument order, default and explicit queues,
immediate one-shot execution, periodic re-arming, live-timer changes and the
successful no-op change of an expired one-shot. Deletion cancels future pending
callbacks, retains a matured callback long enough to run, implements the
documented `ERROR_IO_PENDING` result for notification-less deletion with
outstanding callbacks, supports completion events with correct object lifetime,
and provides scheduler-backed synchronous completion waits for
`INVALID_HANDLE_VALUE`. In the opt-in parallel scheduler those deletion waits
publish exact queue/timer targets: running callbacks hold the wait until the
completion edge, while matured callbacks retained through deletion remain
pumpable at their own due-time retry rather than using a fixed polling interval.
Unit coverage exercises deletion while callbacks are running. The underlying
execution model remains Xenora's cooperative threadpool pump: callbacks are
not parallel host work, do not overlap one another, and legacy execution
flags/maximum-thread metadata do not alter host scheduling. Windows comparison and independent acceptance remain pending.

## Guest WinRT system classes

The bounded WinRT provider adds Foundation property values and observable
collections, RFC-derived URI/form and JSON operations, application
settings, storage folders/files over the synthetic VFS, typed streams and
guest Gamepad objects. Async completion, weak lifetime, collection events
and controller notifications use public Win64 interface contracts and
the existing callback task dispatch. The pure Rust primitives are kept
dependency-free and their five tests passed, including the independent
Python JSON and URI oracle. The original PE32+ witness passed on both
CPU engines at scheduler quanta 1 and 64, with real guest delegate
invocation, VFS/stream/JSON readback and cancellation tests. Existing
WinRT activation, HSTRING and COM extension tests also passed locally.
See [Guest WinRT system classes](runtime/winrt-system.md).

## Guest USER32 windows and messages

The deterministic USER32 model now covers Unicode classes and windows, the
`WM_NCCREATE`/`WM_CREATE` `CREATESTRUCT` handoff, `GWLP_USERDATA` and
`GWLP_WNDPROC`, bounded `cbWndExtra`, synthetic geometry and monitor queries,
same-thread `SendMessage`, a blocking `GetMessage` loop with `PostQuitMessage`,
and clock-driven `SetTimer`/`KillTimer` records including `TIMERPROC`
dispatch. It remains a headless synthetic model with no native window
surface, hardware input, z-order or menu. Windows and Xbox comparisons
remain unverified. An original PE witness passes locally on Apple Silicon
through both the ARM64 DBT and the x86-64 interpreter; independent acceptance is pending.
See [USER32 windows, messages and timers](runtime/thread-messages.md).

The guest GDI32 and USER32 painting subset adds software device contexts,
region algebra and clipping, paths, packed and mapped device-independent
bitmaps, raster operations, alpha blending and TrueType text. Each window
can retain a logical RGBA8 bitmap and a client update region. The message
retrieval path synthesizes pending `WM_PAINT` records ahead of timers and
`UpdateWindow` invokes the owning guest window procedure synchronously.
An original two-window PE32+ witness passed locally on native ARM64 with
both CPU engines at scheduler quanta 1 and 64. The host harness compares all 1,600 final window pixels; the guest
checks the rendered update regions, all mapped backbuffer pixels and
reentrant background erasure. Independent maintainer
acceptance and Windows raster equivalence remain unverified.
See [Guest GDI32 device contexts and USER32 painting](runtime/gdi32.md).

## Guest Windows Imaging Component (WIC)

The bounded `xenora-imaging` CPU crate decodes PNG, baseline JPEG, BMP/DIB,
simple 2D DDS, GIF and TIFF into RGBA8. The guest WIC adapter exposes COM
factories, multi-frame decoders, bitmap transformations, memory-stream
encoding and bitmap locks. File reads remain scoped to the synthetic `C:`
and `P:` virtual file system. The original four-format witness remains a
regression test. The [extended Direct2D, DirectWrite and WIC contract](runtime/render2d-dwrite-wic.md)
documents the new vector, text-analysis and image-encoding pipeline, its
original guest witness, budgets and admitted subsets. Windows comparison,
Xbox hardware and commercial game execution remain unestablished.

## Guest DXGI swapchain presentation

The partial guest DXGI COM interfaces connect synthetic USER32 windows to
Xenora graphics queues and to D3D11 devices from the synthetic adapter.
The factory exposes six synthetic modes, closest matching, windowed
ResizeTarget and an explicit unsupported tearing capability. Swapchains own two or three render-target resources,
track surface references, support bounded resize and kernel-backed latency
credits, and capture explicitly presented images. The native path uses
`MetalPresenter` headless rings and checked texture readback. The six-image
synthetic witness passed locally on the software reference and on native
Metal on Apple M1 Max with API and shader validation. See the
[guest DXGI contract](runtime/dxgi-swapchain.md) for the implemented subset and
its synthetic adapter, timing and resource policies. Independent static
review covered the corrected documented subset; formal maintainer acceptance
and independent runtime reruns are pending. Windows comparison and Xbox hardware are unverified; game execution
remains unsupported.

## Guest Direct3D 9 and Shader Model 3

The synthetic D3D9 and 9Ex stack exposes the admitted public COM
device and resource interfaces, fixed-function and SM1–SM3 bytecode
translation, state snapshots, bounded resource pools and DXVA2
device-manager ownership. The original CPU reference and native Metal
backend consume a checked draw snapshot and compare all attachments
and occlusion counts before publishing results. On Apple M1 Max, 24
crate tests, eight native Metal tests and the three GPU-enabled guest
tests passed, including both guest CPU engines at quanta 1 and 64 with
API and shader validation. Independent maintainer acceptance remains
pending. The [guest D3D9 contract](runtime/d3d9-sm3.md) records the
bounded profile, reproduction commands and local evidence.

## Guest Direct3D 11 and DXBC

The synthetic D3D11 device, immediate and deferred contexts connect
checksummed SM5 bytecode to independent CPU and native Metal execution.
The bounded profile covers 3D dispatch, independent compute binding slots,
indirect arguments, packed vertex inputs, native instanced draw and vertex descriptors, multiple render targets,
depth/stencil and comparison sampling, typed/raw/structured shader SRVs,
contiguous multiword stores, deterministic pixel UAVs, and explicit mip
LOD and gradients across vertex, pixel and compute stages,
and direct-input and computed-value 2-by-2 derivatives, including perspective
and coarse/fine forms. Logical DXGI back-buffer zero rotates across successful
presentations. See the [guest Direct3D 11 contract](runtime/d3d11-dxbc.md)
for the concrete admitted formats, device and context methods, local evidence
and unsupported operations.

## Bounded live HLSL compilation

The new `xenora-hlsl` crate compiles a bounded clean-room textual HLSL subset
into retail-checksummed Shader Model 5 DXBC for `vs_5_0`, `ps_5_0` and
`cs_5_0`. The guest `d3dcompiler_47.dll` compile and preprocess services now
read macro tables, resolve files only inside the synthetic drive and invoke a
real guest `ID3DInclude` object's `Open`/`Close` callbacks under bounded
fixed-point recompilation. The original PE32+ witness reflects and
disassembles the fresh bytecode, then creates D3D11 shaders from it and
verifies one compute dispatch and every pixel of a textured offscreen
triangle. It passed locally on the x86-64 interpreter and ARM64 DBT at quanta
1 and 64, and on Apple M1 Max native Metal with API and shader validation
using the CPU reference as the oracle. This is not full HLSL or `fxc.exe`
compatibility: the language, resource and pipeline subsets remain narrow and
unsupported forms fail explicitly. See the
[bounded HLSL compiler contract](runtime/hlsl-compiler.md). Independent
acceptance, Windows/Xbox behavior and game execution remain unestablished.

## Reproduce

Run on native Apple Silicon with Rust 1.100.0, Xcode 27.2, Python 3.11 or later and LLVM 23.1.6. The verified host was Apple M5 with macOS 27.3. Metal's safe and precise compile options must be available. Use up to four Cargo jobs total across at most two builds, one GPU workload and one fuzz or mutation campaign at a time. The final checkpoint used two Cargo jobs.

```sh
export CARGO_BUILD_JOBS=2
scripts/bootstrap.sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
cargo test --locked --workspace
scripts/assemble-fixture.sh --check
LLVM_BIN="$(brew --prefix llvm)/bin" cargo test --locked -p xenora-decoder --test gfx1030 -- --include-ignored --nocapture
scripts/test-gpu.sh
scripts/demo.sh
scripts/audit/native.sh
scripts/audit/claims.sh
scripts/audit/dependencies.sh
```

The independent CPU validation tests are part of the workspace. The native suite and optional LLVM oracle run separately so CPU-only CI can report them accurately. Final local logs are under ignored `artifacts/`. Keep the historical lab and candidate logs separate.


## Win32 fibers and fiber-local storage

The guest runtime now implements a bounded Win32 fiber subset: thread
conversion, explicit fiber creation, cooperative context switches, deletion,
per-fiber FLS ownership and FLS destructor dispatch. Fiber switches preserve
Win64 nonvolatile integer state, conditionally preserve XMM6-XMM15/MXCSR/x87
state under `FIBER_FLAG_FLOAT_SWITCH`, and update the public `NT_TIB` stack
and fiber-data fields used by stack-limit queries, the fiber macros and SEH.
An original freestanding PE32+ witness exercises a three-fiber ring, deep
recursion, register and floating-point preservation, fiber FLS isolation and
destructors, `RaiseException` inside an active fiber, independent fibers on
worker threads, and deletion of the running fiber. It passes locally in the
ARM64 DBT and x86-64 interpreter, including cooperative quanta 1 and 64; two
additional opt-in two-worker parallel DBT runs pass as compatibility evidence
only and are not schedule-deterministic. No preemptive fiber scheduler,
commit-on-demand fiber stack growth, APC, Windows comparison, Xbox execution
or independent acceptance is claimed.

## GameInput v0 input path

The guest GameInput v0 COM subset is implemented over the deterministic
`xenora-gameinput` host model: current, next, previous and temporal readings
for synthetic gamepad, keyboard and mouse devices; device metadata and
app-local-id lookup; reference-counted reading/device objects; and explicit
scheduler-reentrant dispatcher callbacks with stop/unregister behavior. An
original freestanding PE32+ fixture checks exact public layouts, connection
enumeration, callback payloads and negative results under both the interpreter
and the ARM64 dynamic binary translator. The XInput slots mirror into the same
host model, and the session input publish path mirrors keyboard and mouse
state. This is synthetic host-input plumbing only: no physical HID
interception, Windows comparison, keyboard-layout translation, raw HID report,
haptic playback, force-feedback effect or commercial-title behavior is claimed.

## Synthetic guest HID and DirectInput 8

The [HID, SetupAPI and DirectInput 8 runtime](runtime/hid-setupapi-dinput8.md)
extends the synthetic host input model with a dependency-free descriptor
parser, virtual-device discovery, report transfers, guest HID interpretation
and DirectInput device callbacks, custom formats, buffered events and
clock-driven synthetic effects. The independent Python bit-packing oracle
covers 768 vectors. The original PE32+ witness passed on the x86-64
interpreter and native ARM64 dynamic binary translator at quanta 1 and 64.
These are local Class A synthetic results (CLAIM-LOCAL-HID-DIRECTINPUT8).
Windows and physical HID/force-feedback behavior, Xbox hardware and game
execution remain unverified. Independent runtime acceptance is pending.

## Synthetic frame pipeline

The [guest frame pipeline](runtime/guest-frame.md) is a second, synthetic guest
graphics interface beside the translated command path: heaps, views, mipmapped
textures, depth, instancing, multi-pass rendering and asynchronous submission
with fences, on a software reference and native Metal. Its shaders are authored
for Xenora; it translates no console shader and shows nothing about Xbox
hardware.

## Guest user APCs and alertable waits

`QueueUserAPC`, `QueueUserAPC2`, `NtQueueApcThread` and `NtTestAlert` are backed by a bounded per-thread FIFO. Scheduler injection executes user APCs with the complete interrupted CPU context restored before the originating service is retried. Ordinary routines require an alertable boundary; the documented `QueueUserAPC2` special-user form may preempt at scheduler boundaries. `SleepEx`, `WaitForSingleObjectEx`, `WaitForMultipleObjectsEx`, `SignalObjectAndWait`, alertable `GetQueuedCompletionStatusEx` and alertable `WSAWaitForMultipleEvents` report the I/O-completion result when APC delivery interrupts them. The original freestanding PE32+ witness passes locally in the interpreter, cooperative ARM64 DBT at quanta 1 and 64, and the opt-in parallel DBT scheduler with four workers. Recursive alertable waits nested inside an APC, genuinely pending regular-file I/O, Windows comparison and independent acceptance remain pending.

## Selective parallel wait wakeups

The first combined APC/overlapped-I/O torture witness is now an original freestanding Clang/LLD PE32+ executable: a concurrent writer completes a pending named-pipe `ReadFileEx`, completion arguments and nested user-APC order are checked at an alertable wait, and overlapped cancellation publishes the aborted result. The witness passes in the interpreter, DBT quanta 1/64 and four parallel workers; it is a synthetic scheduling witness, not Windows equivalence evidence.

The SMP threadpool torture witness adds four affinity-placed guest lanes racing through work drains and staggered timer drains. It proves once-only callback completion, exact context/object identity and valid logical-processor execution in the interpreter, DBT quanta 1/64 and four parallel workers. Because threadpool callbacks have no lane ownership and any cooperative pump boundary may execute ready work, the witness intentionally does not claim execution on the draining lane or true host-worker parallelism.

The mailslot/transactional-pipe torture witness overlaps an eight-datagram FIFO mailslot stream with a cross-thread `CallNamedPipeA` message-pipe transaction. It validates datagram ordering, exact byte counts, request/response payloads and thread completion in the interpreter, DBT quanta 1/64 and four parallel workers. Because genuine parallel scheduling allows the client to connect before the server enters `ConnectNamedPipe`, the witness accepts the documented `ERROR_PIPE_CONNECTED` result as the already-connected state rather than requiring a creation-order race. The witness exercises Xenora scheduling and IPC state only; it is not Windows equivalence evidence.

Internally timed cooperative work now participates in parallel admission and parking. A threadpool timer or wait-object deadline prevents idle dispatch from being sealed merely because every current wait is untimed; when it matures, unsuspended blocked threads receive one conservative retry so any checked service boundary can inject ready callbacks, and later blocked leases inherit the same guest-clock deadline. XAudio2/WASAPI and legacy-audio pump deadlines use the same admission rule, with legacy render scheduling now included in the parallel audio tick just as in cooperative turns. The SMP threadpool witness covers this with a one-shot timer maturing behind an unrelated infinite event wait; all four modes pass locally and the four-parallel-worker mode passed 30 consecutive stress runs. The extra wakeups are conservative retry probes, not dynamic multi-worker threadpool execution or realtime wake-order evidence.

Parallel service signals no longer retry every blocked guest thread indiscriminately. The scheduler inspects the authoritative service wait state after a signal: object waits examine their captured event/semaphore/mutex/thread objects, condition-variable and address waiters use persistent wake marks, expired deadlines remain retryable, and APCs are considered only when their ordinary-alertable or special-user delivery rules permit injection. SRW waits now mirror their acquisition predicate, including the shared-reader/writer fairness ticket, synchronization-barrier waits become candidates only after generation publication, mailslot reads inspect the exact server datagram queue, and WaitNamedPipe waits inspect availability for their exact pipe name. Blocking ConnectNamedPipe retries also capture their exact server instance, so only a connected client epoch on that instance makes the parallel lease runnable. Blocking synchronous pipe reads and writes now publish their exact instance, endpoint role, client epoch, direction and write size; readiness inspects the corresponding directional queue, capacity, message-slot and peer-close state, while cancellation of synchronous I/O is itself progress. Pipe connection, pipe-call and transaction wait publication is followed by a scheduler reevaluation edge so progress that raced publication cannot be lost. Threadpool timer, I/O, wait-object, cleanup-group and legacy timer-queue deletion drains carry typed object targets. I/O and wait-object drains no longer use a one-millisecond polling retry; wait-object readiness probes the captured handle without consuming its signal and treats timeout maturity or object mutation as progress. Timer drains account for already running callbacks as well as future deadlines, and state mutation/completion publishes reevaluation after the waiter is visible. Legacy queue and timer deletion waits distinguish running callbacks from matured work retained through deletion: running-only waits have no polling deadline and wake on the exact completion edge, while matured pending work carries its own due-time retry so the cooperative boundary can pump it. Cleanup-group close waits likewise distinguish running members from pumpable queued work, matured timers and ready wait objects; running-only groups are untimed, while future timer and wait-timeout members keep their own deadlines. Blocking `WSAGetOverlappedResult` retries also publish their exact overlapped operation and use publication/recheck so completion cannot race waiter visibility. Blocking socket reads, stream writes and accepts now carry their exact socket handle and operation kind, with readiness derived from the loopback receive queue, orderly-close state, flow-control window or accept backlog; close and terminal-error states are retryable so the service can report them. Scheduler-blocked GDK task-queue dispatches now capture their exact queue handle and port; readiness mirrors the non-consuming queue state, including matured matching callbacks, invalid or finished dispatch states and completion of terminated queues. All current threadpool service wait families carry typed targets; only unknown future target kinds use the conservative fallback. Terminal quiescence reporting now also has direct parallel evidence: the existing mutex-order deadlock witness reports the same two blocked guest thread identifiers with four native workers, with 20 consecutive focused repetitions; the suspended-only quiescence witness likewise reports only the suspended main thread in 10 focused repetitions. This is a scheduling-precision and quiescence-evidence improvement, not proof of realtime wake ordering; the unresolved cross-core memory model, complete per-family targeting and independent validation remain pending.

## Inline fast-memory correctness

Post-merge workspace validation exposed several Hyperion tier-2 fast-memory lifetime faults rather than guest-semantics regressions. Same-base heap growth can still reallocate the dense host vector, so resizing now clears the inline translation table; heap/thread backing release and private-heap destruction do the same. Demand-backed Wave49 pages are excluded from fast memory because zero-reclaim can drop their host boxes during ordinary data writes outside a structural boundary. Direct-mapped fills claim empty slots with a pending-tag compare-exchange and valid entries remain immutable until a structural clear, so concurrent fills cannot pair one page's tag with another page's backing; colliding accesses use the checked helpers. Focused memory, CRT `_expand`, COM stale-object, page-stress, `x86_fastmem` and repeated multicore iterations covering 1, 2, 4 and 8 workers pass locally. This is memory-safety hardening of the synthetic DBT, not certification of the unresolved cross-core x86 ordering model.

## Validation harness alignment

Post-merge workspace validation also exposed harness/version assumptions rather than production regressions. The typed-runtime-service PE witness now reserves room for 3840 import call stubs after the service registry outgrew its former 2048-import harness capacity. Alertable object-wait expectations that predated APC support were corrected to the implemented contracts, and the Unicode/IANA oracle tests prefer an installed Python 3.12/UCD 15.0.0 interpreter before falling back to generic `python3`. These changes make validation measure the intended behavior; they are not Windows compatibility evidence.

## SMP processor affinity and placement

The opt-in parallel runner temporarily exposes its logical worker count as the guest's active group-zero processor topology while a parallel guest session is attached; the deterministic cooperative default still reports the configured profile, normally one processor. Process affinity is validated against the active system mask and applied to existing threads, while per-thread affinity must be a nonempty subset of it. `Get/SetThreadGroupAffinity`, `SetThreadIdealProcessor`, `GetCurrentProcessorNumber` and `GetCurrentProcessorNumberEx` use the same group-zero model. Native dispatch receives synchronized hard affinity masks and uses the ideal processor only as an equal-priority tie-break. A freestanding Clang/LLD PE32+ witness pins two threads to logical processors 2 and 3 and passes with four native workers; focused runtime and dispatch tests pass locally. Detached direct startup again treats the current-thread pseudo-handle as valid for group-affinity queries even though it has no scheduler registration; setting the complete process mask is the no-op inherited state, while unrepresentable restrictions remain refused. Changes do not preempt an already executing bounded slice, multiple processor groups and host physical topology remain unmodeled, the unresolved parallel cross-core memory-ordering boundary is unchanged, and Windows comparison or independent acceptance remains pending.

## Threadpool I/O completion objects

`CreateThreadpoolIo` through `CloseThreadpoolIo` are implemented for overlapped named pipes and Winsock sockets. Armed start notifications are consumed exactly once by completions, callbacks carry the original overlapped/error/byte-count values using the six-argument Win64 ABI, cancellation suppresses an unconsumed notification, and FILE_SKIP_COMPLETION_PORT_ON_SUCCESS suppresses an immediate-success socket callback. Callbacks still use the documented cooperative pump rather than parallel host workers; regular-file binding remains a boundary.

## Pending overlapped named-pipe I/O

Overlapped named-pipe connect, read and write operations now use a bounded process-local pending-operation registry rather than failing every nonzero `OVERLAPPED`. Submission writes `STATUS_PENDING`, completion writes the final status and byte count, valid events are signaled, IOCP associations reserve completion capacity, and the documented `hEvent` low bit suppresses the port packet. `GetOverlappedResult` and `GetOverlappedResultEx` report completion, `ERROR_IO_INCOMPLETE`, cancellation errors and scheduler-backed timeout waits; `CancelIo` is restricted to the initiating guest thread while `CancelIoEx` may cancel matching operations across threads. Pipe `ReadFileEx` and `WriteFileEx` return successful submission and queue their completion routines as I/O-completion APCs. The regular synthetic-file forms transfer immediately at their explicit offsets and then queue the same completion APCs. Thread exit cancels pending pipe operations initiated by that thread, and `CancelSynchronousIo` wakes a thread blocked in a synchronous anonymous or named-pipe transfer with `ERROR_OPERATION_ABORTED`. Focused runtime tests pass locally. Genuinely pending regular-file operations, synchronous cancellation of other device classes, Windows comparison and independent acceptance remain pending.

## Transactional named pipes

`TransactNamedPipe` combines one complete message write and one message response read for local duplex message pipes in message-read mode. The synchronous form carries its write/read phase in scheduler-visible state, so a retry cannot enqueue the request twice; `CancelSynchronousIo` can abort the blocked transfer after the request becomes visible. The overlapped form is a first-class operation in the bounded pending-I/O registry, advancing through write and response-read phases at scheduler boundaries and participating in event signaling, IOCP completion, cancellation and `GetOverlappedResult`. `CallNamedPipeA/W` implement the documented wait/open/transact/close sequence, including `NMPWAIT_NOWAIT`, default, finite and infinite availability waits, byte-pipe rejection and temporary-client closure. Focused runtime coverage passes locally, including a cross-thread round trip, short responses, overlapped completion and validation failures. Anonymous-pipe transaction handles, remote pipes, immediate synchronous completion of overlapped pipe operations, Windows comparison and independent acceptance remain pending.

## Win32 synchronization barriers

`InitializeSynchronizationBarrier`, `EnterSynchronizationBarrier` and `DeleteSynchronizationBarrier` implement bounded process-local barrier generations using the opaque 32-byte Win64 cell. A two-thread scheduler witness confirms that both entrants release and exactly the last arrival returns TRUE; validation coverage includes invalid counts and flags. Spin-count fidelity, deletion safety beyond normal phased use, Windows comparison and independent acceptance remain pending.

## Local mailslots

`CreateMailslotA/W`, `GetMailslotInfo` and `SetMailslotInfo` implement a bounded local mailslot model. A live local name has one server queue; duplicated server handles share that queue, old clients remain bound to the deleted instance after final server closure, and local clients open the same `\\.\mailslot\...` path through `CreateFileA/W` with write access and the documented read-sharing flag. Client writes queue complete datagrams atomically in FIFO order, including empty datagrams, while server reads consume exactly one datagram. A short read fails with `ERROR_INSUFFICIENT_BUFFER` and leaves the datagram queued. Finite and infinite empty-queue reads park in the guest scheduler and are released by writes or their deadline; a zero timeout returns immediately. Focused runtime coverage passes locally, including narrow/wide round trips, finite timeout expiry and a writer waking a blocked reader at cooperative quanta 1 and 64. Remote or domain broadcast collection, overlapped mailslot I/O, security-descriptor/inheritance fidelity, Windows comparison and independent acceptance remain pending.

## Winsock overlapped loopback

The process-local Winsock loopback now supports bounded overlapped send and receive operations, socket IOCP association, `WSAGetOverlappedResult`, cancellation/close completion, and the `AcceptEx`, `ConnectEx` and `GetAcceptExSockaddrs` extension-function path. Original PE32+ witnesses pass through the cooperative scheduler under both the ARM64 DBT and the x86-64 interpreter at quanta 1 and 64, and through the experimental opt-in native parallel DBT scheduler with two workers at the same quanta. This remains loopback-only research behavior. Overlapped send/receive completion routines are represented as I/O-completion APCs for their initiating thread, including routines for operations that complete immediately; the event field is ignored in that form and an IOCP-associated socket rejects the mutually exclusive completion-routine form. No host socket, external network route, production multicore networking, Windows comparison or Xbox execution is claimed.

## Local XUser and XGameSave persistence

Original compiled x86-64 witnesses now exercise the documented local offline
subset of `XUser` and `XGameSave` through both the ARM64 dynamic translator and
the interpreter entry path. One run writes two blobs atomically and a fresh
guest instance on the same explicit save root rereads them byte-for-byte;
negative witnesses cover callback cancellation, short buffers, invalid names,
failed-update rollback, deletion and expired handles. This is local storage
only: no Xbox Live authentication, cloud synchronization, service UI, real
XUIDs, authentic console container format or commercial-title compatibility is
implemented or claimed.

## Multi-group guest compute dispatch

The normal synthetic guest graphics services now record translated gfx1030
compute dispatches into existing command lists, with one constant buffer,
four read-only buffer slots and four unordered-access buffer slots (#2898).
The bounded compiler verifies a uniform runtime countdown, integer
operations and group-private LDS and barriers. The CPU reference and native
Metal execute complete groups.

On one Apple M1 Max with Metal API and shader validation, an original
freestanding PE recorded two dispatches over eight 64-thread groups
in a 2×2×2 grid. All 1,033 UAV words matched independently derived
wrapping arithmetic on the interpreter, ARM64 DBT reference and ARM64 DBT
Metal paths. A refused dynamic index left all UAVs unchanged. Three native
host tests also covered 32, 64, 128 and 256-thread groups, ordinary LDS stores,
barriers inside a uniform loop and checked faults. See the
[guest compute contract](runtime/guest-compute.md) and
`CLAIM-GUEST-COMPUTE-METAL` (class A).
This is local synthetic evidence. Game execution remains unsupported,
other Apple GPUs and Xbox compatibility remain unverified, and maintainer
acceptance is pending.

## Guest DirectStorage COM

The bounded `xenora-streaming` host model now has a guest COM adapter for the
public Windows subset. Original freestanding PE32+ witnesses exercise memory
and file sources, uncompressed/zlib/LZ4/GDeflate/Zstandard payloads, status
entries, real guest events, cancellation and error records. DirectStorage
buffer and texture destinations can target either legacy opaque
`xenora_graphics.dll` resources or live COM `ID3D12Resource` objects; signal
markers can advance either legacy graphics fences or live COM `ID3D12Fence`
objects. The Zstandard witness streams a multi-block RFC 8878 frame into a
buffer, fills mip zero through a texture region and the remaining mips through
multiple subresources, verifies all bytes, consumes the buffer in a DXBC
compute dispatch and exercises checksum, alignment, bounds and released-object
failures. The same images run on both the ARM64 DBT and the x86-64
interpreter. This is synthetic local evidence: no authentic Xbox `IDStorage*X`
ABI, `TILES` destination, GPU Zstandard decompression, GPU-private backing,
application-defined decompression queue, asynchronous worker scheduling or
commercial-title compatibility is claimed.

## Metal ray tracing foundation

`xenora_metal::raytracing` detects `MTLDevice.supportsRaytracing`, builds
bounded triangle and instance acceleration structures and traces ray batches
from compute. On one Apple M1 Max with Metal API and shader validation, eight
native tests matched an independently written CPU reference within the
[documented tolerance](interfaces.md#native-metal-ray-tracing-xenora_metalraytracing).
The persistent backend now also serves the synthetic guest triangle ray
tracing ABI (#2888), with a deterministic software BVH for the reference
path and synchronous native BLAS/TLAS builds, traces and TLAS replacement
behind the Metal path. On one Apple M1 Max, the original PE witness matched
40 independently calculated hit records and 16 exact RGBA8 pixels across
the interpreter, ARM64 DBT reference and ARM64 DBT Metal paths. The focused
native ray tracing suite also passed 11 tests with API and shader validation,
including mirrored-instance culling, updates, handle lifetimes, count caps
and cumulative native allocation refusal/recovery. See the
[guest contract](runtime/guest-raytracing.md) and
`CLAIM-GUEST-RAYTRACING-METAL` (class A).
This evidence covers authored synthetic geometry on that GPU. Broader
Apple GPU behavior, dedicated ray tracing hardware, DXR and Xbox execution
remain unverified. Game execution remains unsupported, and maintainer
acceptance is pending.

## Guest package drive

An opt-in [guest package drive](runtime/package-vfs.md#guest-package-drive)
serves one host package directory to guest programs on `P:`, read-only or under
a copy-on-write overlay. An original x86-64 PE program passed its read, change,
persistence, refusal and C runtime scenarios on the interpreter and the ARM64
translator in local runs on Apple Silicon. A file holds at most 64 MiB and the
overlay 256 MiB and 4096 files. Independent acceptance and the human
host-filesystem security review are pending; there is no Windows or Xbox
comparison and no authentic package format.

## Translated indexed instancing and mip sampling

The translated guest graphics ABI now supports paired per-vertex and
per-instance input streams, absolute instance IDs, up to four sampled
texture views, RGBA8/BC1 mip chains, sampler addressing and filtering,
explicit-gradient sampling, gather and resource queries. Direct and
count-buffer indirect indexed draws retain MRT, depth and stencil outputs.
The original 8×3 PE witness and independent native tests passed on one Apple
M1 Max with Metal API and shader validation. Both guest CPU engines ran the
software reference, and the ARM64 DBT ran native Metal. The known-answer
checks require exact point/BC1, depth, stencil, query and ID results and permit
at most one UNORM8 LSB for filtered RGB. The measured native/reference report
matched all 1,696 bytes after backend ID normalization. Interpolated BC1 palettes are
canonically expanded before native upload when native compressed rounding
would differ from the reference. The evidence is local class A
(`CLAIM-GUEST-TRANSLATED-INSTANCING-METAL`,
`CLAIM-TRANSLATED-MIP-INSTANCE-METAL`). Game execution, arbitrary shaders,
Windows/Xbox comparison and independent maintainer acceptance remain outside
these results. See [the translated guest ABI](runtime/guest-graphics.md#translated-instancing-mip-sampling-and-indexed-indirect-draws).

## Translated shadow and multipass rendering

The synthetic translated guest ABI implements depth-only draws and terminal
fragment discard, comparison sampling, 2D-array and cube views, BC2/3/4/5/7
textures, R32_FLOAT attachments, vertex texture reads, culling, fill modes,
triangle strips with restart and line lists. Resource barriers expose
previously written textures to stage-appropriate shader resource reads. The
native adapter retains and directly reuses bounded native surfaces across
synchronous submissions. The original multipass PE records a shadow map,
instanced scene, line overlay and final attachment-reuse draw. Its analytic
report includes color, depth, stencil and raw R32_FLOAT values. The complete
1,856-byte report matched analytic expected values on both reference CPU
engines and native Metal on Apple M1 Max with API and shader validation.
Native counters confirmed three sampled-surface reuses and one attachment
reuse (class A, `CLAIM-GUEST-TRANSLATED-SHADOW-MULTIPASS-METAL`). See the
[multipass guest ABI](runtime/guest-graphics.md#multipass-translated-graphics)
for the bounded semantics. Xbox hardware verification, game execution and
independent acceptance remain unestablished.

## Guest WASAPI events, clock and capture

The bounded [WASAPI streams](runtime/xaudio2.md#wasapi-shared-streams) now
support event-driven buffering, `IAudioClock`, loopback capture of the final
mix and a synthetic capture device which is silent by default and never opens
the host microphone. An original PE32+ program passed locally under the
interpreter and under the ARM64 translator with a deterministic clock. Nothing
was run on a native audio device for these features or compared with Windows or
Xbox, and independent acceptance is pending (#2899).

## Guest DirectSound and waveform audio

The [DirectSound and WinMM runtime](runtime/dsound-winmm.md) supports a bounded
headless stereo legacy mix, synthetic capture, circular PCM buffers, spatial
controls, effect parameters, waveform callbacks and RIFF navigation. Local
evidence includes independent Python analytical vectors and an original
PE32+ witness on the interpreter and ARM64 translator at quanta one and
sixty-four (`CLAIM-GUEST-DSOUND-WINMM`, class A). Windows equivalence, physical
audio output and capture, Xbox hardware and commercial game execution remain
unverified. Independent maintainer acceptance is pending (#3005).

## Guest XMA2 compressed audio

The [XMA2 source voice and WMA Pro frame decoder](runtime/xaudio2.md#xma2-source-format-and-packet-decoding)
implement bounded packet traversal, spectral reconstruction, variable-length
inverse transforms and multi-stream audio on Apple Silicon. The independent
Python analytical PCM vectors exercise mono, stereo and 5.1 plus generic WMA
Pro channel rotation. The original scheduled PE32+ witness checks stereo loops,
fragmented 5.1 packet ownership, callback order and malformed-input errors on
the interpreter and ARM64 dynamic binary translator at quanta 1 and 64
(class A, `CLAIM-GUEST-XAUDIO2-XMA2-M2`). Evidence is synthetic and headless;
Windows/Xbox output, hardware XMA decoding and commercial game execution
remain unverified. Independent maintainer acceptance is pending (#2994).

## Guest DbgHelp diagnostics

The bounded `dbghelp.dll` registry subset now supports current-process symbol
sessions, PE module metadata, named export resolution, MSVC demangling,
AMD64 unwind-table stack walking, and `MiniDumpNormal` in the synthetic VFS.
An original Clang/LLD executable and companion DLL pass locally on the
interpreter and native ARM64 DBT, including cross-module `.pdata` unwind and
byte-level guest dump readback. The explicitly linked package also passes on
the DBT (class A, `CLAIM-GUEST-DBGHELP`). No PDB/DWARF or host-process access,
Windows or Xbox comparison, or commercial game execution is supported.
Independent maintainer acceptance remains pending. See
[Guest DbgHelp diagnostics](runtime/dbghelp.md).

## Guest CNG block ciphers and key derivation

Guest programs can encrypt and decrypt with AES in ECB, CBC, CFB8 and CFB128,
use PKCS#7 block padding in ECB and CBC, and derive keys with PBKDF2 over
HMAC-SHA1, SHA256, SHA384 or SHA512 (#2916). Expected values are published NIST
SP 800-38A and RFC 6070 and 7914 answers; padded, empty-input and wide-digest
cases use values computed by LibreSSL and Python's `hashlib`. An original
x86-64 PE program passed on the interpreter and the ARM64 translator in local
runs on Apple Silicon. The [documented choices](interfaces.md#cng-aes-block-modes-and-pbkdf2)
have not been compared with Windows or Xbox, and independent acceptance is
pending.

## Guest asymmetric cryptography, key storage and PKCS#12

Issue #2976 extends the BCrypt profile with bounded asymmetric operations,
key formats and key derivation. An explicit in-memory NCrypt software
storage profile provides named and ephemeral keys, policy-checked
operations and protected profile-local transport. Crypt32 imports and
exports password-authenticated PKCS#12 archives, associates certificates
with private keys, converts public-key information, and creates bounded
CMS SignedData and EnvelopedData messages. All 19 CNG tests passed
locally, including independent Python encodings and native OpenSSL
archives. The original PE32+ witness passed on the ARM64 DBT at
quanta 1 and 64 and the x86-64 interpreter, with two guest startups
per mode sharing an explicit storage profile. See the
[implementation and limits](runtime/cng-ncrypt-pkcs12.md) for the
reproduction commands and bounded evidence. Windows and Xbox comparison
and independent acceptance remain pending.

## Guest WinHTTP asynchronous completions

Sessions opened with `WINHTTP_FLAG_ASYNC` report HTTP and WebSocket operations
through the guest's status callback, including `REQUEST_ERROR` results and
cancellation on close. Delivery runs on the calling guest thread without worker
threads and only to loopback peers. The original witness uses cleartext; the
[secure transport and readiness profile](runtime/winhttp-tls-winsock.md)
records the additional TLS and Winsock behavior. See the
[asynchronous contract](interfaces.md#guest-winhttp-asynchronous-completions).
An original PE32+ witness passed locally on one Apple Silicon host under the
ARM64 DBT at quanta 1 and 64 and under the x86-64 interpreter (class A,
`CLAIM-GUEST-WINHTTP-ASYNC`). Windows and Xbox comparison, commercial-title
evidence and independent acceptance are pending.

## Guest Win64 process environment and native runtime

A bounded PEB, normalized process parameters and circular mapped-image loader
lists expose selected Windows 10 22H2 x64 metadata to original PE32+ guests.
Native process, thread, system and virtual-memory queries, counted strings,
version/status helpers and native loader calls share the existing guest service
models. An explicit EXE/DLL package dynamically loads a second DLL and checks
refcounts, both thread creation paths and TLS/DllMain notices. An isolated
parent/child witness also checks process enumeration and environment ownership.
Both CPU engines passed the original tests at scheduler quanta 1 and 64 on
Apple Silicon (class A, `CLAIM-GUEST-PEB-NTDLL-ABI`). See the [supported ABI and
limits](runtime/peb-ntdll-abi.md). Independent acceptance, Windows comparison
and Xbox launch behavior remain unestablished.

## Secure WinHTTP and Winsock loopback readiness

The original HTTPS and Winsock witness passed locally on native ARM64 macOS
with the dynamic binary translator at scheduler quanta 1 and 64 and the
x86-64 interpreter at quantum 64 (class A, `CLAIM-GUEST-WINHTTP-TLS-WINSOCK`).
It covers session-root TLS validation against synthetic ECDSA and RSA peers,
HTTP and secure WebSocket bytes, callbacks and certificate metadata, strict
negative validation and redirect cases, cooperative polling, event waits,
and socket mode transitions. The [runtime profile](runtime/winhttp-tls-winsock.md)
describes the admitted interfaces and limits. Certificate-ignore options are
explicitly refused by the current immutable TLS engine. Independent static
claims and semantic review found and prompted corrections. Maintainer
acceptance and independent runtime reruns remain pending.

## Guest OLE Automation safe arrays

`oleaut32.dll` now exports the documented `SAFEARRAY` surface: creation from
bounds and vectors, descriptor and data allocation, destruction, locking and
access, dimension, element-size, variable-type and bound queries, pointer and
element access, deep copy, copy-into-target and redimension. Descriptors and
element buffers live on the private OLE Automation heap and are tracked by
descriptor address, so a foreign descriptor is refused instead of interpreted.

`VT_BSTR` and `VT_VARIANT` elements are deep-owned: storing duplicates the
caller's payload and reading returns a fresh string or a copied variant.
`VariantClear`, `VariantCopy` and `VariantCopyInd` now handle `VT_ARRAY`,
including the `VT_BYREF | VT_ARRAY` indirection, and still refuse a descriptor
Xenora did not create.

The Win64 layout (24 bytes plus eight per dimension, `pvData` at `0x10`,
`rgsabound` at `0x18`) and the documented dimension order — `rgsabound[0]` is
left-most while `rgIndices[0]` is right-most, so the right-most dimension is
contiguous — are covered by a registry-level suite and an original 118-check
PE32+ witness that reads the descriptor fields itself. The witness runs on the
x86-64 interpreter and on the ARM64 dynamic binary translator at scheduler
quanta 1 and 64.

Limits are 4096 live descriptors, 16 dimensions and 16 MiB of element storage
per array. `VT_RECORD`, `VT_UNKNOWN`, `VT_DISPATCH`, `VT_DECIMAL`, `VT_EMPTY`
and `VT_NULL` elements and zero-element creation are refused with documented
results rather than guessed. `SafeArrayRedim` publishes a new `pvData`, so a
guest must re-read the field after a resize. All evidence is local synthetic
guest execution on Apple Silicon: there is no Windows comparison, no Xbox
execution and no commercial-title compatibility, and independent acceptance is
pending.

## Guest property store and PROPVARIANT helpers

`propsys.dll` now exports the text form of a `PROPERTYKEY`
(`PSPropertyKeyFromString`, `PSStringFromPropertyKey`), an in-memory property
store (`PSCreateMemoryPropertyStore`) with the `IPropertyStore`,
`IPropertyStoreCapabilities`, `INamedPropertyStore` and
`IPersistSerializedPropStorage` interfaces, `PSGetPropertyFromPropertyStorage`,
and the `propvarutil.h` helpers: comparison, type conversion, the
`PropVariantTo*` coercions, the vector initializers and the `VARIANT` bridge.
`PropVariantCopy` and `SHStrDupW` are new, and `PropVariantClear` now releases
`BSTR` values and counted vectors with the strings they own.

The store keeps values on the host and hands the guest copies it owns. All four
views share one reference count, and the last `Release` destroys every value and
view; calling through a destroyed view stops the guest. The serialized buffer is
a bounded `[MS-PROPSTORE]` encoder and decoder whose layout is Xenora's own,
because Microsoft documents the buffer as opaque. Damaged, truncated or
oversized input returns a typed error and never panics.

Evidence is 16 codec unit tests, 15 PE-bound tests with hand-derived expected
values, and an original PE32+ x86-64 witness that passes on the x86-64
interpreter and on the ARM64 dynamic binary translator at scheduler quanta 1 and
64. The witness declares every interface identifier and structure itself. Error
codes the public pages do not state, rounding, the text of booleans, string
comparison details and the serialized layout are Xenora policy and are listed in
[the runtime document](runtime/propsys.md), together with the forms that stop
the guest. All evidence is local synthetic guest execution on Apple Silicon:
there is no Windows comparison, no Xbox execution and no commercial-title
compatibility, and independent acceptance is pending.

## Guest security descriptors, SDDL and tokens

The dependency-free security crate represents public binary security data
types and SDDL, including context-dependent SID aliases, explicit creator
SID inheritance and bounded object-type access evaluation. The 25 local
crate tests passed, including 34 independent Python-derived wire fixtures
and 32,768 deterministic malformed-input and truncation checks. Guest
Advapi32 exposes live token handles, thread impersonation, explicit access
checks and descriptor metadata on supported synthetic objects. The independent
integration rerun passed 21 tests, including the PE witness on both CPU
engines. Maintainer acceptance remains pending. See the [security runtime contract](runtime/security-sddl.md) for
the bounded scope and research tasks.

## Remaining work

- Native parallel guest execution is present only as an experimental opt-in
  integration (`Scheduler::run_parallel`, `--parallel-workers`). The former
  process-wide checked-memory mutex is replaced by a page-granular model:
  striped read/write page locks (multiply-mixed 4 KiB page to stripe) carry
  data exclusion, while backing-storage stability uses thread-local
  announcements with a mutation flag/quiescence scan, so hot translated
  accesses never read-modify-write a shared global cache line. Service
  dispatch and memory-structure mutation remain serialized through the
  structural boundary, and locked fallback instructions hold every stripe
  because their operand is decoded inside the interpreter. Before it can be
  treated as a production multicore runtime it still needs a realtime in-block
  executable-memory mutation retirement gate with direct-link re-enablement,
  slice-boundary rather than realtime affinity migration, incomplete
  wait-family-specific targeted wakeups, and independent validation.
  Service-side affinity and ideal-processor metadata now feed native dispatch,
  and exact object/condition/address/APC wait states limit needless retries.
  Workers now park
  reactively on the dispatch condition variable instead of polling, the audio
  pump is integrated through deadline-tightened parking, package startup
  accepts `--parallel-workers`, and an adversarial cross-thread code-patching
  witness passes with two and four workers.

See the [current limitations](../README.md#current-limitations) for the outstanding items. The active research steps are: finish the remaining RDNA2 wave execution and mesh stages, translated texture sampling, broader resource binding and synchronization. Close independent claims, status, history and review findings against the current candidates, and verify the [runtime redistribution blockers](licenses.md#runtime-redistribution-review) before closing the redistribution gate (G11).

## Synthetic shell path services

Guest programs can now use the documented `shlwapi.dll` path string helpers and
string comparisons, the `kernelbase.dll` `PathCch` family, and the
`shell32.dll` known-folder, directory-creation and `CommandLineToArgvW`
subset (#2930). Paths resolve only inside the synthetic `C:` drive; the host
filesystem is never read or written. A registry-level suite covers the
combining, canonicalizing, trimming, find, rename and existence helpers and
the `MAX_PATH`/`PATHCCH_ALLOW_LONG_PATHS` contracts, and an original
freestanding PE32+ x86-64 program parses command lines, creates and queries
known folders, builds a directory tree, and checks the `PathCch` and `MaxPath`
failure classes. It passed locally on the ARM64 dynamic binary translator and
the x86-64 interpreter. See the [documented choices](interfaces.md#shell-path-services-shlwapidll-kernelbasedll-and-shell32dll);
no Windows or Xbox comparison, host directory access, real package mount,
`PathIsDirectoryEmpty` or commercial-title compatibility is claimed, and
independent acceptance remains pending.

## Guest DCE/RPC and NDR serialization

The process-local RPC runtime and original NDR20/NDR64 codecs expose
bounded UUID and binding services, type and local DCE ES procedure
serialization, and guest invocation.
The [guest RPC contract](runtime/rpcrt4-ndr.md) records the admitted profile,
remaining format research and local evidence. The native Rust/oracle tests,
registry tests and original PE32+ witness passed on Apple Silicon, with the
guest exercised on both engines at scheduler quanta 1 and 64. Windows
procedure encoding equivalence and independent runtime acceptance remain
unverified.

## Audio codecs

The `xenora-audio-codecs` crate decodes linear PCM, ITU-T G.711, IMA and
Microsoft ADPCM, FLAC (RFC 9639) and Ogg Vorbis with floor types 0 and 1,
including chained logical streams with fresh per-link state and granule
trimming, and reads Standard MIDI Files with
metrical and SMPTE timing, and SoundFont 2.01 banks with 16- and 24-bit sample
pools for its reference synthesiser, which applies the ten default and the
explicit SoundFont modulators, the six-phase volume envelope, a two-pole
resonant low-pass filter and four-point interpolation. Each codec is checked against an independent Python oracle in the
crate's `tests` directory; floor 0 has no known encoder, so its curve and packet
checks use synthetic vectors derived from section 6.2.3. The loader calls the codecs for `msacm32`, `winmm`
and the wave resource path; it does not call the FLAC, Vorbis or SoundFont
synthesis code yet. This is local Apple Silicon evidence, not Windows or Xbox
comparison.
