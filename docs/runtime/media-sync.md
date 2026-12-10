# Host media synchronization and guest Media Foundation

`xenora-media` is an original host-side middleware core for deterministic
timestamp synchronization. It uses an audio sample clock as the master clock
and makes bounded decisions for decoded video frames supplied in presentation
order. The synchronization core is safe Rust. The crate also contains a narrow
native media boundary in `native`; object ownership, CoreFoundation types and
VideoToolbox calls are confined to that module rather than distributed through
the synchronizer.

The loader uses the native decoder for a bounded guest Media Foundation
source reader. Separate guest services route the decoded samples through the
existing WASAPI audio and DXGI presentation interfaces. The host timestamp
synchronizer remains a standalone, independently tested scheduling primitive.

## Time and master clock

Media timestamps use 100-nanosecond integer units. A stream duration may be
zero, which explicitly models a zero-duration stream. Nonzero streams are
bounded to twenty-four hours. The audio sample rate must be between 8,000 and
384,000 Hz.

The master position is computed from the total sample count with exact integer
arithmetic. A single-sample position is truncated to whole 100-nanosecond
units, but the truncation is recomputed from the total count rather than added
to the previous position. Rounding therefore does not accumulate. One call may
advance at most ten minutes of samples at the configured rate. The clock clamps
at the declared stream duration instead of running past it or overflowing.
Pausing makes clock advancement a no-op; resuming continues from the same
position.

## Timestamped frame queue

A caller supplies opaque frame identifiers, presentation timestamps and positive
frame durations. The bounded queue accepts at most 32 frames by default; a
smaller capacity may be configured. Validation rejects:

- zero-duration frames;
- frame durations above sixty seconds;
- timestamp arithmetic overflow;
- frames extending beyond the stream duration;
- regressed or overlapping presentation timestamps;
- frames queued after input was finished;
- frames in a zero-duration stream;
- a full queue.

Gaps between frames are permitted because real video streams may be sparse.
The caller owns compressed-bitstream parsing and decode ordering and must feed
frames in presentation order.

## Decisions

`AvSynchronizer::evaluate` is deterministic and stateful. It returns one of:

- `WaitingForFrame` when input is unfinished and no frame is queued;
- `Paused` while playback is paused;
- `Hold` when the next frame is in the future, or after the final presented
  frame until its duration expires;
- `Present` when the frame is due, including lateness up to the configured
  tolerance;
- `Drop` when the master clock is beyond the frame end plus that tolerance;
- `LoopRestarted` after end of input when a finite or infinite loop remains;
- `EndOfStream` when input is finished, the queue is empty, the final frame
  duration has expired and no loop remains.

`Present` and `Drop` consume one frame. `Hold` does not. While a presented
frame remains inside its duration, an empty queue still reports `Hold` for that
frame; `WaitingForFrame` means there is no active frame either. The default
lateness tolerance is 20 ms and may be configured up to ten seconds. A stale
frame is dropped when a queued newer frame is already due, even if the stale
frame is inside that tolerance. This is a host-side scheduling policy, not a
real-time guarantee and not a Windows Media Foundation compatibility claim.

## Seek, pause and looping

`seek_units` accepts positions inside the declared stream duration, clears
not-yet-presented frames, forgets the finished-input state and moves the master
clock to that position. The caller is responsible for replacing its decoder or
reader and feeding replacement frames after the seek. Out-of-range seeks fail
without changing state.

`LoopMode::Count(n)` means `n` additional passes after the first pass.
`LoopMode::Forever` repeats indefinitely. At a loop restart the clock returns
to zero and the input-finished state is cleared so the caller can queue the
same presentation timestamps for the new pass. Zero-duration streams cannot
loop because they would never make progress.

## Lifecycle and concurrency

The synchronizer is internally synchronized and may be cloned or shared between
producer and clock threads. `close` expires subsequent operations. A poisoned
lock is reported rather than hidden. The core performs bounded work per call;
it does not spawn threads, sleep or block a UI or render thread.

## Bounded PCM input

`pcm::WavPcmReader` accepts original canonical RIFF/WAVE input containing
integer PCM16 samples. The whole file is validated before any sample is exposed.
The input is bounded to 64 MiB; mono and stereo streams between 8,000 and
384,000 Hz are accepted. The reader checks the RIFF size, chunk truncation,
duplicate `fmt` or `data` chunks, PCM format tag, bit depth, byte rate, block
alignment and whole-frame data length. Unknown chunks, including odd-sized
chunks with padding, are skipped without interpreting their contents.

Blocks are bounded to 480,000 frames. Positions and durations are computed in
100-nanosecond units with exact integer arithmetic rather than accumulated
floating-point time. The reader exposes reset, end-of-stream and short final
blocks explicitly. This WAV reader supports only integer PCM16. The separate native decoder
handles embedded AAC and PCM in MOV/MP4 containers.

## Native container decoding

`native::NativeAvDecoder` accepts an unprotected regular local MOV, MP4 or
M4V file of at most 64 MiB, with a single H.264 (`avc1`) video track and an
optional AAC or PCM audio track. AVFoundation demultiplexes compressed video
samples and converts supported audio to interleaved signed little-endian
PCM16. Supported audio is mono or stereo at integral rates from 8 to 384 kHz.
The container duration must be positive and at most twenty-four hours. AVFoundation is configured to require precise duration and timing and forbid every external media reference, including other local files. Protected content is refused before track inspection.

Compressed video samples carry one frame and at most 16 MiB; dimensions are
bounded to 4096 pixels per axis, frame duration to sixty seconds, and marker
samples to 64. A change in decoded dimensions is refused; the admitted stream retains a fixed size. VideoToolbox requires hardware acceleration and the decoder
checks the selected hardware-decoder property before exposing output. It
requests 32-bit BGRA, locks the retained pixel buffer for reading, and copies
only the active width from each row to account for native stride.

Compressed AVAssetReader output arrives in decode order. The decoder first
indexes the edited presentation timestamps (at most 1,000,000 timestamps),
then decodes synchronously through VideoToolbox and retains frames pending
presentation order, bounded to 32 frames and 256 MiB of logical pixel bytes.
It compares the decoded callback timestamp and duration to the sample's
output timestamp and duration, accounting for container edits. A reorder
bound violation fails explicitly. The separate `NativeVideoDecoder` retains
its original single-track IOSurface-backed fixture path.

Audio output is checked against its declared sample rate, channels, signed
16-bit interleaved format, sample count, duration and block size. A chunk is
bounded to four seconds of 384 kHz stereo PCM16 (6,144,000 bytes). CoreMedia
copies bytes across segmented block buffers. Timestamps are derived from
edited CoreMedia rational time and truncated to whole 100-nanosecond units. Each cached PCM chunk retains its rational origin, so a seek inside a later packet rounds the absolute sample grid only once.

`NativeAvDecoder::seek` initializes a replacement reader before replacing
the current pipeline and returns `SeekOutOfRange` for positions beyond the
container duration. It decodes video from the beginning to preserve reference
frame state, discards earlier presentation frames and trims the first
straddling PCM chunk to its first eligible sample using rational arithmetic.
Seek is bounded by the input and index limits; it is not a constant-time
random-access decoder. No decoder thread, playback timing guarantee, network
input or protected content is supported.

## A/V synchronization evidence

The original fixtures in `fixtures/media` are synthetic and locally generated.
The MOV contains six 16×16 H.264 frames at exact 30 Hz presentation times with
frame reordering disabled. The WAV contains 9,600 stereo PCM16 frames at
48,000 Hz, exactly 0.2 seconds. Every video frame boundary is exactly 1,600
audio samples.

The native integration test decodes all six frames through VideoToolbox on the
host hardware and feeds their timestamps into `AvSynchronizer`. At each exact
frame boundary the audio-master decision is `Present` with zero lateness. The
test therefore checks frame-exact host synchronization without accumulating
floating-point or truncation drift. It is not a real-time playback guarantee
and does not use commercial media.

## Native and guest verification

The original embedded-audio fixtures add six 32×32 H.264 frames with AAC stereo
or PCM mono audio at 48 kHz and a 24-frame 128×128 H.264 AAC fixture with
actual presentation reordering. The generator verifies that the reordered
compressed output contains a descending edited presentation timestamp; the
decoder returns the complete ascending 30 Hz presentation grid. The native
checks use independently calculated region colors with a per-channel H.264
tolerance of 16 (native fixture inspection measured a maximum difference of
13), check AAC sine amplitude and frequencies and compare all 9,600 mono PCM
samples exactly. Tests also cover off-grid audio trimming, end-of-stream,
rewind and preserving the stream after an out-of-range seek. These tests
supplement the original WAV/16×16 MOV synchronization and bounds coverage.

On December 5, 2026, all 34 focused `xenora-media` tests passed locally on
Apple M1 Max. All nine loader CPU regression tests passed (three media
foundation, one DXGI presentation and five WASAPI tests). All four
GPU-feature media foundation tests passed with Metal API and shader
validation enabled, including the mounted package-drive witness. Native
Metal and the DBT software reference reported zero differing presented pixel
bytes and zero differing captured PCM samples. The platform startup,
attribute lifetime and stream-tick regression tests also passed.

```sh
cargo test --locked -p xenora-media
cargo test --locked -p xenora-loader --test guest_media_foundation
MTL_DEBUG_LAYER=1 MTL_SHADER_VALIDATION=1 cargo test --locked -p xenora-loader --features gpu-tests --test guest_media_foundation -- --test-threads=1
```

## Guest Media Foundation source reader

The loader implements a bounded `mfplat.dll` and `mfreadwrite.dll` subset
using public Win64 Media Foundation interface layouts. `MFStartup` accepts
`MFSTARTUP_FULL` and `MFSTARTUP_NOSOCKET` with process reference counting,
and `MFShutdown` rejects an unbalanced call. The new typed service catalog
registers `MFCreateMemoryBuffer`, `MFCreateAlignedMemoryBuffer`,
`MFCreateSample`, `MFCreateFile`, `MFCreateSourceReaderFromURL` and
`MFCreateSourceReaderFromByteStream`. `MFCreateMediaType` continues to use the
existing attribute-object implementation. `IMFMediaBuffer`, `IMFSample`,
reader-created media types, `IMFByteStream` and `IMFSourceReader` use public
vtable slots with bounded object and payload ownership (up to 256 live
objects, 16 buffers per sample, 256 attributes per supported object,
nonzero memory buffers up to 64 MiB and alignment masks up to 511). Unsupported methods return explicit errors.

The URL factory admits absolute guest `C:` and mounted `P:` paths with strict
UTF-16 and synthetic VFS resolution and refuses traversal and network schemes.
`MFCreateFile` creates a read-only, seekable stream snapshot from that VFS;
the byte-stream factory accepts Xenora's own live stream objects. The decoder
consumes only bounded guest VFS bytes. A private temporary directory and file
are created and cleaned within the synchronous factory call, and only owned
sample bytes and metadata remain in process state. The total live byte-stream
and decoded sample cache is capped at 128 MiB, with up to 65,536 samples per
track, a 64 MiB decoded-video sample bound and a 32 MiB cached-audio sample
bound. This eager cache supports deterministic reads and seeking without
retaining live AVFoundation objects across guest calls. There is no guest
`IStream` model, and `MFCreateMFByteStreamOnStream` returns `E_NOTIMPL`.

`IMFSourceReader` exposes native H.264 and AAC/PCM media descriptions and
current decoded media types. Native audio attributes describe the actual
source format, and the video frame rate is reported when a rational rate is
available. `SetCurrentMediaType` interprets public major/subtype GUIDs from
reader-created types or guest media types through their public attribute getters. Optional requested frame size/rate, channel count, sample rate, bit depth, block alignment and byte rate must agree with the decoded format. Incompatible or wrongly typed constraints fail before changing the current type. It
supports RGB32 and ARGB32 byte layouts (B, G, R, opaque alpha) and audio PCM16
or normalized FP32 (conversion from cached PCM16), rejecting unsupported
major/subtype combinations. No resampling or scaling is performed. Current
types report decoded rate, channel count, bits, alignment, average byte rate,
frame size and independent-sample attributes as applicable.

The reader exposes stream selection, `ReadSample` (including individual
streams and any-stream ordering), timestamps, stream-tick, current-media-type
change and end-of-stream flags, `GetPresentationAttribute` for container duration,
`Flush`, and `SetCurrentPosition` with `GUID_NULL` and `VT_I8` media time.
Cached seeks reset both track cursors, choose the first eligible video frame
and calculate the first eligible PCM frame using rational timestamps. `ANY_STREAM` chooses the earliest selected stream event. Genuine timestamp gaps emit a null-sample `STREAMTICK`; one-unit truncation at a contiguous boundary does not produce a tick. The fixed local track set never produces `NEWSTREAM`.

The original PE32+ playback fixture feeds decoded PCM through WASAPI
`IAudioClient`, `IAudioRenderClient` and `IAudioClock`; it copies video into
the guest graphics resource path and presents through DXGI. The harness
checks captured audio frequencies and amplitude, color regions at all six
frame boundaries, CPU interpreter/ARM64 dynamic binary translator (DBT)
parity, and native headless Metal texture readback when enabled. The Metal
path uses the existing textured draw and presentation adapter. The witness also opens a read-only mounted P: package on both CPU engines and checks refusal of invalid paths and media.
These are original synthetic fixtures and local class A evidence on one
Apple Silicon host. Independent maintainer acceptance remains pending.
There is no claim of Windows, Xbox, physical audio or display timing,
real-time A/V playback, protected-content or commercial-title compatibility.
