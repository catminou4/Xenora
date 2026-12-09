# Guest audio runtime

Xenora's original audio implementation combines the safe Rust XAudio2 model
(`crates/xaudio2`), the guest ABI and memory controller (`crates/loader`), and a
native Apple Silicon PCM output crate (`crates/audio`). The scheduled guest
runtime renders audio independently of voice state queries. It produces signed
float stereo at 48 kHz from validated original guest buffers. XAudio2 and the
bounded Windows Audio Session API (WASAPI) render streams share the output, and
[WASAPI capture streams](#wasapi-shared-streams) record it or a synthetic
signal.

By default the output is headless. It keeps the most recent two seconds of
interleaved stereo PCM, accessible to the harness through
`ServicesState::take_guest_audio_samples`. Set `XENORA_AUDIO_OUTPUT=coreaudio`
when launching a scheduled guest to request the macOS default audio device.
Set `XENORA_AUDIO_INTERPOLATION=cubic` to select bounded four-point
interpolation for source samples. The default is linear. An invalid selection
or a device initialization failure is reported. The
native endpoint is opt-in, so ordinary test runs leave the device closed.
XTRE hosts can select a monotonic clock with either session type's
`new_with_system_clock` constructor before running a scheduled guest.

This is a bounded Windows API research implementation. No comparison with
Windows or Xbox hardware or compatibility with commercial games is claimed.

## Guest ABI

The guest imports `XAudio2Create` or `XAudio2CreateWithVersionInfo` from
`xaudio2_9.dll`. The loader creates objects and their vtables in the guest
address space, resolves the handles with generation checks, and retains
voice tombstones until the engine is released. `IUnknown` methods belong
only to the engine and to the [built-in effect objects](#built-in-effects).
The public vtable sizes are 13 entries for `IXAudio2`,
19 for `IXAudio2Voice` and `IXAudio2SubmixVoice`, 29 for
`IXAudio2SourceVoice`, and 20 for `IXAudio2MasteringVoice`.

`WAVEFORMATEX` uses an 18-byte header. A PCM voice also accepts the 16-byte
`PCMWAVEFORMAT` prefix at the end of a readable guest mapping. Compressed and
extensible formats require the exact supported extension length.

Microsoft specifies tight packing for the XAudio2 structures. The loader
reads these Windows x64 layouts with checked guest-memory accesses.

| XAUDIO2_BUFFER field | Offset | Size |
| --- | ---: | ---: |
| Flags | 0 | 4 |
| AudioBytes | 4 | 4 |
| pAudioData | 8 | 8 |
| PlayBegin | 16 | 4 |
| PlayLength | 20 | 4 |
| LoopBegin | 24 | 4 |
| LoopLength | 28 | 4 |
| LoopCount | 32 | 4 |
| pContext | 36 | 8 |

| XAUDIO2_VOICE_STATE field | Offset | Size |
| --- | ---: | ---: |
| pCurrentBufferContext | 0 | 8 |
| BuffersQueued | 8 | 4 |
| SamplesPlayed | 12 | 8 |

`XAUDIO2_VOICE_SENDS` and `XAUDIO2_SEND_DESCRIPTOR` are each 12 bytes, with a
32-bit count or flag followed by an 8-byte guest pointer. A null send list
selects the mastering voice and an empty list disconnects output. The only
send flag accepted is `XAUDIO2_SEND_USEFILTER`. Descriptors, matrices and
channel gains are copied only after pointer and count validation.

Public sources: [buffer layout](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/ns-xaudio2-xaudio2_buffer),
[voice state](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/ns-xaudio2-xaudio2_voice_state),
[send list](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/ns-xaudio2-xaudio2_voice_sends),
[voice interfaces](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nn-xaudio2-ixaudio2voice),
[boundary flags](https://learn.microsoft.com/en-us/windows/win32/xaudio2/xaudio2-boundary-values-and-flags).

## Voices and deferred operations

An engine has one mastering voice and supports bounded source and submix
voice tables. Mastering formats support mono, stereo and 5.1 at 44.1 or 48 kHz.
Submix input rates are multiples of 100 Hz in the documented rate range.
Xenora bounds an engine to 256 sources, 64 submixes and 32 sends per voice.
Sources can send to submixes or the mastering voice. Submix sends must point
to a later processing stage or the mastering voice. All destinations of a
voice must belong to its engine and have the same input sample rate. Active
sends keep their destination alive. See [filters](#filters) and
[built-in effects](#built-in-effects) for per-voice processing.

Xenora validates the finite global gain, channel gain and destination-major
matrix coefficients against the documented amplitude bounds. Each matrix
maps source channel S to destination channel D at index `source_channels * D + S`.
Mastering voices have a global gain. `SetChannelVolumes` and
`SetOutputMatrix` apply to source and submix voices. A null matrix destination
is valid when the voice has exactly one send.

`Start`, `Stop`, `ExitLoop`, `SetVolume`, `SetFrequencyRatio`,
`SetChannelVolumes` and `SetOutputMatrix` support deferred operation sets.
`CommitChanges` selects the set in submission order as one atomic change.
Commit zero selects all pending sets. Ordinary calls during an audio pass take
effect at the next pass boundary. Immediate callback gain and pitch adjustments
can affect the active buffer, while start, stop and loop-exit remain deferred
until the next pass. A stopped engine applies new commands immediately and
stopping it commits pending sets. Getters return recently requested values
even before commitment, while the renderer uses committed values. Xenora
limits pending and committed-next-pass operations together to 4,096 per
engine and refuses rerouting while an output-matrix command is pending for
that voice. Destruction removes pending commands referencing the destroyed
voice.

Public sources: [operation sets](https://learn.microsoft.com/en-us/windows/win32/xaudio2/xaudio2-operation-sets),
[submix creation](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2-createsubmixvoice),
[output voices](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2voice-setoutputvoices),
[channel gains](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2voice-setchannelvolumes),
[matrix indexing](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2voice-setoutputmatrix),
[default channel mapping](https://learn.microsoft.com/en-us/windows/win32/xaudio2/xaudio2-default-channel-mapping).

## Filters

Source and submix voices created with `XAUDIO2_VOICE_USEFILTER` have a voice
filter, and a send created with `XAUDIO2_SEND_USEFILTER` has its own filter.
`SetFilterParameters`, `GetFilterParameters`, `SetOutputFilterParameters` and
`GetOutputFilterParameters` use the 12-byte packed
`XAUDIO2_FILTER_PARAMETERS` structure. The type must be one of the six public
values, `Frequency` must be in 0 to 1 and `OneOverQ` above 0 and at most 1.5.
Microsoft Learn allows a frequency of zero, which holds the filter state, so
Xenora accepts it. Values outside these ranges, NaN and infinities report
`E_INVALIDARG`. A filter call on a voice or send without a filter reports
`XAUDIO2_E_INVALID_CALL`. A null destination in the output filter calls
selects the only send.

The low-pass, band-pass, high-pass and notch responses use the state variable
recurrence published for `XAUDIO2_FILTER_PARAMETERS`, evaluated in the listed
order, so the low output reads the previous band sample. The following are
Xenora choices, not documented Windows behaviour:

- The default settings (low-pass, frequency 1, damping 1) are documented as
  equivalent to a bypass. Xenora passes the signal through unchanged and
  still updates the filter state.
- Microsoft publishes no recurrence for the one-pole types. Xenora uses
  `y(n) = F * x(n) + (1 - F) * y(n-1)` for the low-pass and `x(n) - y(n)` for
  the high-pass, and ignores `OneOverQ`.
- The frequency 1 and damping 1.5 corner is marginally stable. A filter that
  stops producing finite samples fails the render of that voice.

Processing runs in single precision, in the voice order of the public voice
documentation: a source voice converts to its destination rate, applies its
filter, its volume and its effect chain, then its channel volumes and output
matrix. A send filter applies to the routed signal of that send, in the
channels of the destination.

## Built-in effects

`CreateAudioVolumeMeter` and `CreateAudioReverb` are the `xaudio2_9.dll`
exports behind the inline `XAudio2CreateVolumeMeter` and `XAudio2CreateReverb`
functions. Each returns an object with the `IUnknown` methods only. A chain
holds a reference to its effects, so the guest can release its own reference
after `SetEffectChain`. Only these objects are accepted in a chain: any other
readable object, which would be an XAPO implemented by the guest, reports
`E_NOTIMPL`, a null effect reports `E_INVALIDARG` and an unreadable pointer
reports `E_POINTER`.

Source, submix and mastering voices take a chain at creation or through
`SetEffectChain`, and the packed `XAUDIO2_EFFECT_CHAIN` (12 bytes) and
`XAUDIO2_EFFECT_DESCRIPTOR` (16 bytes) layouts are read. Xenora limits a
chain to 16 effects and a runtime to 128 effect objects. An instance processes
one voice at a time. The channel count a chain produces is fixed when the voice
is created, a mastering chain keeps the channel count, and a disabled effect
must not change it. A refused chain leaves the previous chain in place.
`SetEffectChain` is refused inside a voice callback and while an effect
operation is pending for the voice.

`EnableEffect`, `DisableEffect`, `GetEffectState`, `SetEffectParameters` and
`GetEffectParameters` address effects by their index. Enabling, disabling,
reverb settings and filter settings take operation sets. Effect enabling and
effect settings applied with `XAUDIO2_COMMIT_NOW` inside a callback affect the
current pass. These getters report committed values, unlike the volume and
matrix getters above.

### Volume meter

The meter passes its input through and reports the peak and root mean square
level of every channel over the latest processing pass, measured at its
position in the chain. `GetEffectParameters` takes the 20-byte packed
`XAUDIO2FX_VOLUMEMETER_LEVELS`: either array pointer may be null, not both,
and `ChannelCount` must match. Both arrays are checked before either is
written. The meter has no settings, so `SetEffectParameters` reports
`E_NOTIMPL`.

### Reverb

The reverb accepts the 57-byte packed `XAUDIO2FX_REVERB_PARAMETERS`, validated
against the published ranges, on the layouts 1 to 1, 1 to 6, 2 to 2 and 2 to 6
channels at processing rates from 20,000 to 48,000 Hz. As the public
documentation describes, time settings are relative to 48 kHz: 300 ms of
reflections delay is 150 ms on a 24 kHz voice. Xenora applies the same scaling
to the decay time and computes the room filter corner against 48 kHz.

The delay network is an original Xenora design and does not reproduce the
output of the Windows reverb. A room filter feeds one delay line per input.
Each output takes a diffused early reflection after the reflections delay and,
after the further reverb delay, four feedback combs with shelving filters in
their loops followed by two all-pass sections. Density sets the weight of
three of the four combs, room size scales the comb lengths, and the equalizer
gains lengthen or shorten the decay below and above their corners. The center
and low-frequency channels of a 5.1 output are silent, and the rear channels
take the rear delay and no direct signal. The listener position,
position matrix and side delay settings are validated and stored but have no
audible effect. An infinite decay time is refused.

The public pages disagree in two places. The prose for `HighEQGain` says zero
keeps the same decay, while its table maps 8 to 0 dB; Xenora follows the
table. The published Rust metadata gives a minimum room size of 0, while
Microsoft Learn gives 1; Xenora follows Learn.

### State, tails and rendering

Filter and effect memory carries across render calls. `Stop` without
`XAUDIO2_PLAY_TAILS` discards it, and with that flag the source stops
consuming buffers and keeps processing silence. `DisableEffect` resets the
memory of that effect, flushing buffers keeps it, and a failed render of a
voice resets it. A running engine keeps rendering while silence would still
change a filter state, a reverb tail or a meter level. A failed render commits
no filter or effect state.

Public sources: [filter parameters](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/ns-xaudio2-xaudio2_filter_parameters),
[filter types](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/ne-xaudio2-xaudio2_filter_type),
[voice processing order](https://learn.microsoft.com/en-us/windows/win32/xaudio2/xaudio2-voices),
[voice filters](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2voice-setfilterparameters),
[output filters](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2voice-setoutputfilterparameters),
[send descriptor](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/ns-xaudio2-xaudio2_send_descriptor),
[effect chain](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/ns-xaudio2-xaudio2_effect_chain),
[effect descriptor](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/ns-xaudio2-xaudio2_effect_descriptor),
[setting a chain](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2voice-seteffectchain),
[effect parameters](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2voice-seteffectparameters),
[enabling effects](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2voice-enableeffect),
[stopping a source](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2sourcevoice-stop),
[creating a reverb](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2fx/nf-xaudio2fx-xaudio2createreverb),
[creating a volume meter](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2fx/nf-xaudio2fx-xaudio2createvolumemeter),
[reverb parameters](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2fx/ns-xaudio2fx-xaudio2fx_reverb_parameters),
[volume meter levels](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2fx/ns-xaudio2fx-xaudio2fx_volumemeter_levels),
[published room size constant](https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/Media/Audio/XAudio2/constant.XAUDIO2FX_REVERB_MIN_ROOM_SIZE.html).

## Formats and queued buffers

The supported linear formats are PCM16, packed PCM24 and finite IEEE float32
in mono, stereo or six-channel 5.1, at source rates from 1,000 to 200,000 Hz.
Canonical WAVEFORMATEXTENSIBLE PCM and float forms are accepted, with matching
valid-bit counts and implicit or canonical channel masks. The Microsoft RIFF
ADPCM subset supports mono and stereo blocks with the seven standard
predictors and 32–512 samples per block. A terminal partial block must include
its complete per-channel header. The decoder reads only submitted bytes,
decodes complete payload bytes and pads the remaining decoded frames with
silence. Compressed play and loop lengths still select whole decoded blocks.
The decoder checks predictor indexes, delta, block and sample counts before
producing finite normalized PCM. Custom coefficients, XMA1 and other
unmodeled wave-format encodings are refused. The XMA2 source format and
standalone WMA Pro frame decoder described below support a bounded additional
codec profile.

## XMA2 source format and packet decoding

`WAVE_FORMAT_XMA2` (`0x0166`) uses the packed 52-byte
`XMA2WAVEFORMATEX` structure. The loader first reads the base header and
requires `cbSize == 34`, then reads the complete extension through checked
guest memory. The public fixed layout is as follows.

| Field | Offset | Size |
| --- | ---: | ---: |
| WAVEFORMATEX | 0 | 18 |
| NumStreams | 18 | 2 |
| ChannelMask | 20 | 4 |
| SamplesEncoded | 24 | 4 |
| BytesPerBlock | 28 | 4 |
| PlayBegin | 32 | 4 |
| PlayLength | 36 | 4 |
| LoopBegin | 40 | 4 |
| LoopLength | 44 | 4 |
| LoopCount | 48 | 1 |
| EncoderVersion | 49 | 1 |
| BlockCount | 50 | 2 |

The fixed structure has no trailing seek table or stream descriptors. The
speaker order follows the canonical channel mask. The voice model accepts version 4,
16-bit source depth, `nBlockAlign == 2 * nChannels`, rates 24, 32, 44.1 and
48 kHz, and mono, stereo, quad (FL, FR, BL, BR) or 5.1 with an unspecified or
canonical speaker mask. Each stream has two channels except the last stream
of an odd-channel configuration. The packet reader bounds the number of
streams to eight. The voice graph currently admits at most three for 5.1.
The average compressed byte rate is metadata. Block sizes must be nonzero
multiples of 2,048 bytes, block and sample counts must be consistent, and the
declared extent is limited to 64 MiB. Invalid structures or ranges report
`E_INVALIDARG`. Structurally valid unmodeled configurations report
`E_NOTIMPL`.

Public layout and buffer sources: [DirectXTK Wave Formats](https://github.com/microsoft/DirectXTK/wiki/Wave-Formats),
[XAUDIO2_BUFFER](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/ns-xaudio2-xaudio2_buffer),
[SubmitSourceBuffer](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2sourcevoice-submitsourcebuffer).

The `xma` module reads fixed 2,048-byte packets. Each has a 32-bit
most-significant-bit-first header containing a six-bit frame-start count, a
15-bit continued-frame bit count, three bits required to be zero under this
bounded profile and an eight-bit file-order packet skip count. Stream `s`
starts at packet `s`. Frames begin with a 15-bit length that includes the
prefix itself and can cross packets, including across a length-prefix split.
Packet-local zero fill is checked once the declared frame starts are consumed.

`XmaPacketReader` retains the current packet and at most one lookahead per
stream, plus bounded ownership metadata and one exact frame. It reads on
demand and validates continuation lengths, frame-start counts, zero padding,
frame lengths and overlapping packet ownership as it advances. Complete
traversal also detects unowned packets. `Xma2Data::parse` uses the same reader
and validates the complete extent before returning any frame.

## WMA Pro spectral decoder

`xma_decoder::XmaDecoder` consumes reassembled `XmaFrame` values. Its XMA2
profile uses 512 samples per channel per frame and up to four subframes of
128, 256 or 512 samples. A standalone `WmaProDecoder` accepts explicitly
configured WMA Pro frames, separate from container/packet extraction. Public
compression-flag and sample-rate rules select transform lengths from 64 to
8,192 and up to 32 subframes, with one to eight channels. It supports common
and independent channel partitions, variable-length coefficient codes with
scalar/vector and run-level escapes, critical-band scale factors with DPCM,
resampling and differential reuse, stereo sum/difference and per-band
multichannel decorrelation with explicit rotations or published default
matrices through six channels. The generic LFE channel applies the cutoff
formula described by the public decoder reading to the spectrum. That cutoff
is a Xenora interpretation of the public reading. The pinned implementation's
subsequent inverse-scaling writes leave its exact LFE output uncertain.

The inverse type-IV cosine transform uses a radix-two FFT with f64
intermediate values and sine windows adapted to adjacent block sizes.
Overlap history is retained across frames. The first raw output is the
priming interval and `finish` emits retained half-frame history followed by
zeros. Frame parsing, inverse scaling and overlap are transactional on
failure. The bit reader, codebook depth, subframe count, compressed-frame
storage, escape and quantizer ranges are bounded. Unsupported frame-level
postprocessing, reserved transform flags and unknown generic compression
flags return explicit errors. The optional DRC byte is consumed as metadata,
and raw trim metadata is exposed by `last_trim`.

The format interpretation was re-derived from public FFmpeg n7.1 at commit
`b08d7969c550a804a59511c7b83f2dd8cc0499b8`:
[`wmaprodec.c`](https://github.com/FFmpeg/FFmpeg/blob/b08d7969c550a804a59511c7b83f2dd8cc0499b8/libavcodec/wmaprodec.c),
[`wma.c`](https://github.com/FFmpeg/FFmpeg/blob/b08d7969c550a804a59511c7b83f2dd8cc0499b8/libavcodec/wma.c) and
[`wma_common.c`](https://github.com/FFmpeg/FFmpeg/blob/b08d7969c550a804a59511c7b83f2dd8cc0499b8/libavcodec/wma_common.c).
The original Rust implementation uses attributed numerical codebooks, critical
frequencies and default decorrelation matrices derived from
[`libavcodec/wmaprodata.h`](https://github.com/FFmpeg/FFmpeg/blob/b08d7969c550a804a59511c7b83f2dd8cc0499b8/libavcodec/wmaprodata.h)
under LGPL-2.1-or-later. The table module preserves its original copyright
notice and describes the prefix-tree representation. See
[dependency license decisions](../licenses.md).

## XMA2 playback and fragmented submissions

The voice renderer discards the first priming output of each stream and joins
subsequent 512-sample blocks and the final overlap tail in stream order.
Declared sample coordinates determine play and loop regions. A submission
with all region fields zero uses the format's defaults. A nonzero explicit
region overrides those defaults, with 128-sample alignment in the explicit
buffer descriptors as described for Xbox XMA buffers in public Microsoft
XAudio2 documentation. Metadata defaults retain exact sample coordinates.
Finite repeats and infinite repeats (255), `ExitLoop`, `GetState` and
end-of-stream use the existing source clock. The model preserves authored
loop sample positions; continuity depends on the authored signal at the
loop endpoints. Nonzero bitstream trim is refused by source voices until
its relationship to the XMA2 container timeline is established. The raw
frame decoder exposes the data without applying the public FFmpeg file
reader's separate start and end trimming conventions.

Packet-aligned submissions can form a fragmented logical extent. The first
fragment supplies the optional play and loop region. Subsequent fragments
carry zero region fields. The extent becomes ready at its nominal block
count and size, or when an end-of-stream submission identifies a shorter
final block. Pending extents count towards the 64 physical-buffer limit and
are silent until complete. All fragment contexts receive `OnBufferStart` in
submission order before the extent is read. The first context remains the
current context during playback and looping. Processing-pass byte estimates
account for pending explicit regions before estimating nominal extents. All fragments remain owned until
retirement and then receive `OnBufferEnd` in order. A final end-of-stream
flag generates the stream-end event. This grouped ownership convention is
Xenora's bounded policy for packet chains that span guest buffers; individual
fragment completion timing has no Windows or Xbox comparison.

The renderer reads packets directly from validated guest ranges, including
noncontiguous fragments and a codec frame crossing a fragment boundary. It
allocates decoder state only when audio is first read. Each active extent
caches three decoded frames and one loop checkpoint. A discontinuous seek
requiring at least 4,096 new frame decodes is refused. No full decompressed
asset is retained. Malformed traversed packets or frames fail without
committing the failed render segment, and the guest pump delivers
`OnVoiceError`. Physical packet read faults identify the fragment context;
codec syntax faults identify the fragment where the frame begins. Selected
play regions can finish before the whole extent is traversed, so an unused
suffix is not certified. The memoryless clock APIs refuse active compressed
playback. Rate changes through `SetSourceSampleRate` are explicitly refused
for XMA2.

Decoded samples pass through the existing frequency-ratio resampler,
spatialization matrix, voice/channel gain, filters, submix, effects and
mastering graph. The quad default routing adds rear channels to the
corresponding fronts during stereo fold-down and maps them to back channels
in a 5.1 destination. This is a bounded CPU and headless audio model, with
no hardware decoder or real-device timing claim.

Independent synthetic PCM references are generated with Python's standard
library. Tests compare original compressed frames with analytical full-window
PCM, including variable-size transitions, spectral band energy, peak frequency
bin, temporal error and correlation, coefficient escapes and multistream
alignment. The sustained 997 Hz sine and a 350–6,800 Hz sweep combined with
a 2,140 Hz tone are generated by direct forward MDCT and quantization, and
the reconstructed targets measure 73.68 dB and 72.34 dB signal-to-noise
ratio respectively in the local synthetic test. Deterministic mutation tests exercise compressed packet and frame
inputs and malformed format headers. The original PE32+ witness covers
stereo and fragmented 5.1 playback, callbacks, loops, exact capture and
corrupt-input refusal under the ARM64 translator and x86-64 interpreter.
The evidence is limited to public format reading and locally executed
synthetic data; no proprietary Xbox encoder, Windows/Xbox audio output or
commercial game has been used. Independent maintainer acceptance is pending.

Reproduce the codec vectors and PE witnesses with:

```sh
python3 crates/xaudio2/tests/xma_decode_oracle.py --check
fixtures/pe/xaudio2-xma2/build.sh --check
cargo test --locked -p xenora-xaudio2
cargo test --locked -p xenora-loader --test guest_xaudio2_xma2 --test xaudio2_services
```

The model checks buffer lengths, alignment, offset overflow, play/loop
regions, flags and the 64-buffer queue limit. Compressed-buffer regions are
translated from aligned blocks to decoded frame positions. The guest owns
audio payload bytes until the buffer completes, is flushed, or the voice is
destroyed. Stopping alone retains the queued buffer. The loader validates the
entire readable range on submission. The mixer obtains the required bytes through `GuestMemory` during rendering.
The model stores guest addresses and lengths. Malformed or stale bytes
produce explicit faults and source callback errors. A failed source does
not commit its failed render segment.

A completed play region releases the buffer. Finite and infinite loops
retain exact frame cursors and issue loop events at the boundary. `ExitLoop`
ends the current loop pass. A stopped voice resumes from its retained cursor;
a stopped flush removes all queued buffers. A started flush preserves its
current buffer. A flush which empties the queue discards fractional resampler
progress. End-of-stream resets the stream sample counter.

Public sources: [WAVEFORMATEX](https://learn.microsoft.com/en-us/windows/win32/api/mmreg/ns-mmreg-waveformatex),
[WAVEFORMATEXTENSIBLE](https://learn.microsoft.com/en-us/windows/win32/api/mmreg/ns-mmreg-waveformatextensible),
[ADPCM overview](https://learn.microsoft.com/en-us/windows/win32/xaudio2/adpcm-overview),
[Microsoft RIFF multimedia data standards](https://www.mmsp.ece.mcgill.ca/Documents/AudioFormats/WAVE/Docs/RIFFNEW.pdf),
[public wave-format layout notes](https://github.com/microsoft/DirectXTK/wiki/Wave-Formats),
[buffer ownership](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2sourcevoice-submitsourcebuffer).

## PCM mixing and output

The renderer reads bounded spans of guest PCM or compressed blocks, tracks
fractional source progress using fixed integer phase arithmetic, and applies
frequency ratio conversion. The source and submix graph is rendered in
processing-stage order at the receiving buses' input rates. Linear
or bounded cubic source interpolation retains the logical loop-neighbor history
across quanta. Submix and mastering rate conversion uses causal linear
interpolation, with a one-input-frame delay for unequal rates. The interpolators
do not include a band-limited anti-alias filter. The device mix is
stereo at 48 kHz. Xenora's default 5.1 fold-down preserves left and right,
folds center and surrounds with `1/sqrt(2)` gain, and omits LFE. Custom send
matrices override voice-level mappings. Same-rate routing borrows its input
and per-source routing accumulates directly without a second PCM allocation.
The mixer accumulates in finite wide precision across engines and WASAPI
streams, preserving opposing gains until the final device mix is clipped.

One quantum contains 480 stereo frames. The cooperative guest scheduler
uses the monotonic ten-millisecond deadline to schedule a guest-owned
processing worker. It also considers that deadline when guest threads are
waiting. After a host stall, the scheduler advances to the next deadline
on the original timeline and records the skipped periods in `missed_quanta`.
This bounds catch-up work and avoids a burst of overdue renders. WASAPI capture
streams mark the skipped periods as lost data. The worker dispatches callbacks through the existing Windows x64
callback task ABI. The CoreAudio pull callback touches only the lock-free
PCM ring. It never executes guest code or accesses guest memory. For older
unscheduled test entry points, a valid `GetState` renders one quantum; in a
scheduled guest it reads state without causing playback to advance. Such a
query also renders a quantum while a filter, an effect tail or a meter level
is still changing.

When a callback is registered, source playback is segmented at buffer and
loop boundaries. `OnBufferStart` runs before the source bytes are read,
`OnBufferEnd` before the next buffer is read, and `OnLoopEnd`, `OnStreamEnd`
and processing-pass start/end are sequenced on the guest worker. A pass-start
callback can supply queued audio; a buffer-end callback can submit the next
buffer within the same quantum. The worker indexes callback pointers by live
voice generation and checks the guest callback vtable before each invocation. It blocks another guest thread's
voice destruction or final engine release while a callback is executing.
Creation and destruction from inside a voice callback are refused.
Callback-enabled destinations above 48 kHz are explicitly unsupported.

The native driver owns a macOS DefaultOutput AudioUnit on a separate thread.
It configures interleaved float PCM at 48 kHz and uses a fixed-capacity
single-producer, single-consumer ring with atomic frame slots. Output is
prefilled before start when possible. The callback writes its requested PCM
directly into the device buffer and initializes every underrun frame. The device callback allocates no
memory, takes no lock, and fills a shortage with silence while counting
underrun frames. Over-capacity producer submissions count rejected frames.
Stop, uninitialize and component disposal are performed on the native owner
thread. The scheduler lets queued frames drain before pausing an idle unit for reuse.
Final guest teardown requests a graceful, asynchronous drain and disposal on
the device owner thread. A one-second host-monotonic liveness/drain deadline
bounds an unresponsive output. Initial device negotiation has a five-second
response deadline, and subsequent control operations have two seconds. A failed native session refuses further native starts;
it does not silently fall back to offline playback.
The guest completion callbacks report mixer consumption, which can precede
physical device playback by the bounded ring depth. Stop and reset prevent
further synthesis or queue consumption. Already mixed frames can still reach
the device before the ring drains.

Public sources: [sample-rate conversions](https://learn.microsoft.com/en-us/windows/win32/xaudio2/xaudio2-sample-rate-conversions),
[buffer start callback](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2voicecallback-onbufferstart),
[buffer end callback](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2voicecallback-onbufferend),
[voice destruction](https://learn.microsoft.com/en-us/windows/win32/api/xaudio2/nf-xaudio2-ixaudio2voice-destroyvoice),
[AudioUnit render callback](https://developer.apple.com/documentation/audiotoolbox/aurendercallback),
[Apple Audio Unit programming guide](https://developer.apple.com/library/archive/documentation/MusicAudio/Conceptual/AudioUnitProgrammingGuide/TheAudioUnit/TheAudioUnit.html).

## WASAPI shared streams

`CoCreateInstance` accepts local activation of `MMDeviceEnumerator` after
COM apartment initialization. `GetDefaultAudioEndpoint` returns a synthetic
default device for `eRender` or `eCapture` and for the console, multimedia and
communications roles; other values return `E_INVALIDARG`. `IMMDevice::Activate`
supplies `IAudioClient`. The supported shared-mode format is 48 kHz mono or
stereo PCM16 or float32, including corresponding extensible descriptions. The
endpoint buffer holds at least one 10 ms period of 480 frames and at most one
second.

| Device | Stream flag | Service | Stream behaviour |
|---|---|---|---|
| render | none | `IAudioRenderClient` | queued frames join the shared mix |
| render | `AUDCLNT_STREAMFLAGS_LOOPBACK` | `IAudioCaptureClient` | records the final shared mix |
| capture | none | `IAudioCaptureClient` | records the synthetic capture signal |

`AUDCLNT_STREAMFLAGS_EVENTCALLBACK` combines with each of the three. `LOOPBACK`
on the capture device returns `AUDCLNT_E_WRONG_ENDPOINT_TYPE`, and in exclusive
mode returns `E_INVALIDARG`. Exclusive mode and every other stream flag return
`E_NOTIMPL`. `GetService` returns `AUDCLNT_E_WRONG_ENDPOINT_TYPE` for the render
or capture service which does not match the stream.

### Buffers and stream control

A render client reports padding and buffer size. `GetBuffer` and
`ReleaseBuffer` validate the packet range, frame count, outstanding request and
calling guest thread, and silent packets are supported. Thread retirement
reclaims an outstanding uncommitted packet and its zero-frame ownership before
the guest thread environment block may be reused; committed frames remain
queued.

`Start` on a started stream returns `AUDCLNT_E_NOT_STOPPED` and `Stop` on a
stopped stream returns `S_FALSE`. `Reset` requires a stopped stream with no
outstanding buffer (`AUDCLNT_E_NOT_STOPPED`,
`AUDCLNT_E_BUFFER_OPERATION_PENDING`), discards queued frames and captured
packets and returns the clock to zero. Xenora returns `S_OK` from a repeated
`Reset`, where Microsoft documents `S_FALSE`.

### Event-driven buffering

An `EVENTCALLBACK` stream needs `SetEventHandle` before `Start`, which
otherwise returns `AUDCLNT_E_EVENTHANDLE_NOT_SET`. `SetEventHandle` takes an
event handle with `EVENT_MODIFY_STATE` access. A null, closed or non-event
handle returns `E_INVALIDARG`, and a polled stream returns
`AUDCLNT_E_EVENTHANDLE_NOT_EXPECTED`. A later call replaces the event. The
stream keeps the event object, so closing the handle afterwards does not change
which event it sets.

After the scheduled audio worker completes a 10 ms period, it sets the event of
every started stream with a buffer ready: a render stream with free space, or a
capture stream with a queued packet. A guest thread blocked in
`WaitForSingleObject` wakes through the ordinary cooperative scheduler. `Start`
sets no event. If the audio output fails, the streams stop and their events are
set once so that a blocked thread wakes. The parallel scheduler does not drive
the audio device.

### Capture and loopback

Each completed period appends one packet of up to 480 frames to every started
capture stream. A loopback stream records the final clipped device mix, which
includes XAudio2 voices and every WASAPI render stream. A capture-device stream
records a synthetic signal: silence by default, or finite interleaved stereo
samples of at most ten seconds which a host harness loads with
`ServicesState::set_wasapi_capture_signal`. The signal advances only while a
capture-device stream is started. **The host microphone is never opened.** A
mono client receives the mean of the two channels, and PCM16 saturates.

`GetBuffer` returns the oldest packet with its device position and timestamp.
With nothing queued it reports zero frames and returns
`AUDCLNT_S_BUFFER_EMPTY`. A second `GetBuffer` returns
`AUDCLNT_E_OUT_OF_ORDER`. `ReleaseBuffer` accepts the whole packet, which
removes it, or zero, which keeps it for the next call; another count returns
`AUDCLNT_E_INVALID_SIZE`. Both calls must come from the same thread.
`GetNextPacketSize` and `GetCurrentPadding` report the size of the oldest
packet.

`AUDCLNT_BUFFERFLAGS_SILENT` marks a packet whose samples are all zero.
`AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY` marks the first packet after data was
lost: a full capture buffer drops the newest packet, a stop and restart
interrupts the stream, and a scheduled period which the device missed is not
recorded.

### Stream clock

`IAudioClock` is available from `GetService`, as documented, and also from
`QueryInterface` on the audio client; the clock reports the client as its
`IUnknown` identity. `GetCharacteristics` returns
`AUDIOCLOCK_CHARACTERISTIC_FIXED_FREQ`. Microsoft defines position units only
relative to the frequency. Xenora uses bytes: `GetFrequency` returns 48,000
times the bytes per frame, and `GetPosition` returns a byte offset in the stream
format.

The position counts frames the device has moved: frames consumed from a render
queue, and frames produced for a capture stream, including lost ones. It is
monotonic until `Reset`, and `Stop` freezes it. A render underrun does not
advance it, which differs from the uniform rate Microsoft describes. The
timestamp is in 100 ns units of the guest performance counter. While a stream is
running it is the reading taken at the last device period; after `Start` or
`Stop` and before the next period it is the time of the call.

### Not supported

Physical device enumeration, `EnumAudioEndpoints` and device collections,
exclusive mode, other stream flags such as `NOPERSIST` or
`AUTOCONVERTPCM`, session controls, endpoint properties and cross-apartment
marshaling are not implemented. No WASAPI behaviour here has been compared with
Windows or Xbox. See [COM services](com.md) for the wider activation boundary.

The original program `fixtures/pe/wasapi-capture` runs under the interpreter
and under the ARM64 translator. A dedicated guest thread feeds a ramp from the
render event while loopback and capture streams run, and the program checks the
captured packets bit for bit, the clock and the refused calls. The test then
requires the same device PCM from both engines. This is a local headless result
with a deterministic clock; independent acceptance is pending.

Public sources:
[shared initialization](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-initialize),
[stream flags](https://learn.microsoft.com/en-us/windows/win32/coreaudio/audclnt-streamflags-xxx-constants),
[mix format](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-getmixformat),
[default endpoint](https://learn.microsoft.com/en-us/windows/win32/api/mmdeviceapi/nf-mmdeviceapi-immdeviceenumerator-getdefaultaudioendpoint),
[event handle](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-seteventhandle),
[service access](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-getservice),
[reset](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclient-reset),
[render buffer](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiorenderclient-getbuffer),
[release buffer](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiorenderclient-releasebuffer),
[loopback recording](https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording),
[capture buffer](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiocaptureclient-getbuffer),
[capture release](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiocaptureclient-releasebuffer),
[next packet size](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudiocaptureclient-getnextpacketsize),
[clock position](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclock-getposition),
[clock frequency](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclock-getfrequency),
[clock characteristics](https://learn.microsoft.com/en-us/windows/win32/api/audioclient/nf-audioclient-iaudioclock-getcharacteristics).

## Verification and limits

The local CPU tests check hand-derived PCM vectors, deferred operations, graph
matrix orientation, mono/stereo/5.1 routing, fractional progress, sample-rate
conversion, loop seams, clipping and inaccessible guest-memory boundaries.
The guest integration tests compile original PE32+ code and exercise the
runtime through the ARM64 dynamic binary translation scheduler. The filter
tests compare rendered sine levels with the transfer function of the published
recurrence, and the effect tests check meter levels, reflection delays, decay,
tails and refused chains. The original program `fixtures/pe/xaudio2-effects`
runs under the interpreter and under the translator; its sixteen rendered
quanta must be bit-identical between the two. The native
AudioUnit tests are explicit opt-ins separate from the headless suite. On an
Apple M1 Max running macOS 27.2.1, the scheduled guest test compared nonzero
PCM from the original callback fixture and confirmed that the CoreAudio
callback consumed frames from the native ring (class A,
CLAIM-AUDIO-M1-NATIVE-PULL). The original C++ fixture exercised 24 combined
XAudio2 and WASAPI quanta with exact PCM readback (class A,
CLAIM-GUEST-AUDIO-M1-SCHEDULED). With the native device and monotonic clock,
the combined test also verified all source frames, exact permitted sample
pairs, overlapping output and native ring consumption (class A,
CLAIM-GUEST-AUDIO-M1-NATIVE-COMBINED). A separate native test filled a paused
queue with 1,024 stereo frames, requested asynchronous finish, verified that
submission closed and all frames were consumed, and joined the disposed
AudioUnit owner (class A, CLAIM-AUDIO-M1-NATIVE-DRAIN). These are local
results and independent acceptance remains pending.

Reproduce the focused tests with:

```sh
cargo test --locked -j 4 -p xenora-xaudio2 -p xenora-audio
cargo test --locked -j 4 -p xenora-loader --test guest_xaudio2 --test guest_xaudio2_effects --test guest_xaudio2_callbacks --test guest_xaudio2_fractional_clock --test guest_xaudio2_pcm_prefix --test xaudio2_services --test guest_wasapi --test guest_wasapi_capture --test wasapi_services --test guest_audio_stream
cargo test --locked -j 4 -p xenora-loader --lib wasapi
fixtures/pe/wasapi-capture/build.sh --check
XENORA_AUDIO_OUTPUT=coreaudio cargo test --locked -j 4 -p xenora-loader --test guest_xaudio2_callbacks guest_xaudio2_samples_reach_native_output -- --ignored
XENORA_AUDIO_OUTPUT=coreaudio cargo test --locked -j 4 -p xenora-loader --test guest_audio_stream guest_sustains_both_audio_apis_on_native_output -- --ignored
XENORA_AUDIO_OUTPUT=coreaudio cargo test --locked -j 2 -p xenora-xtre --test native_audio -- --ignored --test-threads=1
cargo test --locked -j 4 -p xenora-audio --test output native_finish_drains_a_paused_queue_and_disposes_the_owner -- --ignored
```

Engine flags, XAPOs implemented by a guest, other effect libraries such as
FXAPO or HRTF, `xaudio2_8.dll`, guest WMA Pro containers, XMA1 decoding, engine callback
registration, host microphone capture and commercial Xbox
execution remain unsupported. No filter or reverb output has been compared with Windows or Xbox
audio, and independent acceptance of the filters and effects is pending.
The real-time path has bounded processing and buffering, and the reported
underrun and reject counters describe the actual output. No general latency
or zero-xrun guarantee is made.
