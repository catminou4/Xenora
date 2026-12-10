# Guest DirectSound and waveform audio

Xenora models the public desktop DirectSound and Windows multimedia (WinMM)
interfaces for original PE32+ guest programs. The implementation runs in Rust
on native ARM64 macOS. Tests use a headless synthetic audio clock and capture
buffers, and never open a host microphone or require a physical audio device.

## Audio device and clock

The guest sees one synthetic render endpoint and one synthetic capture
endpoint. The cooperative scheduler observes the injected 100 ns guest clock
and advances the legacy audio mix on a 10 ms, 480-frame grid at 48 kHz. A
DirectSound voice keeps its own activation tick and fractional source-frame
phase, including when it starts partway through a period. The period mixes
DirectSound render buffers and WinMM waveform output into interleaved stereo
PCM and feeds that mix back into DirectSound capture. WinMM waveform input
produces deterministic silence in the requested PCM representation.

`ServicesState::take_legacy_audio_samples` provides retained stereo frames to a
host harness, up to ten seconds per drain. `legacy_audio_losses` records
retention drops and missed device periods. When a host clock skips periods,
DirectSound advances positions and crossed notifications arithmetically,
resets effect history and fills missed capture with silence. WinMM advances
by elapsed sample counts and discards missed retained render output. DirectSound
position queries, stops and parameter changes observe the period boundary;
WinMM queue transitions observe elapsed guest time. The legacy mix is separate
from the existing scheduled XAudio2 and WASAPI processing pass. Native parallel
scheduler audio pumping is outside this contract.

## DirectSound buffers and interfaces

`dsound.dll` exposes the A/W enumeration callbacks, `GetDeviceID`, render and
capture creation, and full-duplex creation. A default endpoint alias resolves
to a stable synthetic GUID. Enumeration invokes the guest callback with the
default and explicit endpoint records, respecting an early false result.

`IDirectSound` and `IDirectSound8` expose device capabilities, cooperative
level, sound-buffer creation and duplication and speaker configuration. The
primary buffer supports format control and the listener view. Secondary
buffers admit unsigned PCM8, signed PCM16/24/32 and IEEE float32 with one, two
or six channels at 100–200,000 Hz. The six-channel layout is front left/right,
center, low frequency effects and rear or side left/right. The stereo mix adds
the corresponding surround and center at a factor of 1/√2 to each front
channel, leaving low-frequency effects out of the fold-down. Six-channel
capture places the stereo mix in the front channels and fills the remaining
channels with silence. Extensible wave formats are admitted for canonical
layouts with valid bits equal to container bits. `GetFormat` returns the
canonical 18-byte `WAVEFORMATEX` representation.

A `Lock` returns up to two guest-addressable spans and `Unlock` validates their
addresses and lengths before publishing the bytes. The wraparound and whole
buffer/write-cursor flags are supported. Duplicated secondary buffers share
PCM backing while keeping independent cursor, playback and control state.
Microsoft's restriction on duplicating effect-capable buffers is enforced.
Primary and secondary buffer references and interface aliases have bounded
lifetimes. Playback advances with continuous fractional linear interpolation
and configurable frequency, logarithmic volume and stereo balance. Looping
and one-shot playback expose their status and cursors; physical buffer loss is
outside the synthetic device model. Position notifications signal resolved
guest event objects at crossings, including wrap and stop, and are coalesced
per event between drains.

`IDirectSound3DListener` and `IDirectSound3DBuffer` admit finite position,
velocity, nonparallel front/top orientation, distance and rolloff factors,
Doppler factor, cone angles and attenuation. Normal, head-relative and disabled
modes have immediate and deferred setters. `CommitDeferredSettings` applies
pending controls. Listener orientation is stored as an orthonormal basis. The mix uses
a normalized listener right vector, bounded
radial Doppler, inverse distance attenuation and a cone with interpolated
decibel attenuation.

`IDirectSoundBuffer8::SetFX` supports the Echo, Chorus, Flanger, Parametric EQ,
Compressor, Gargle and Waves Reverb effect classes and exposes their parameter
objects through `GetObjectInPath`. Echo is a bounded feedback delay, EQ uses a
peaking biquad with semitone bandwidth and Waves Reverb uses a Schroeder-style
comb/all-pass topology. Modulation and compression are original synthetic
floating-point algorithms derived from public parameter ranges. The controls,
parameters and tested numerical properties have local CPU evidence. The
proprietary Windows DMO signal paths have not been compared. Effect chains can
contain at most eight effects, and a nonempty `SetFX` chain requires a buffer
of at least 150 ms and inactive playback. Hardware effects, capture effect
descriptors and nondefault spatial algorithm GUIDs are refused.

The model admits 256 COM interface addresses, 16 MiB per PCM buffer, 64 MiB
aggregate PCM accounting including duplicates, and 64 notifications per
buffer. Capture and full-duplex objects use the same synthetic clock and mix.
Cooperative `WRITEPRIMARY` mode forbids secondary playback. Speaker
configuration is guest state, with stereo headless output.

## Waveform output and input

`waveOutGetNumDevs` and `waveInGetNumDevs` report one device each. Device caps,
open/close, prepare/unprepare, queue submission and position queries support
mono and stereo PCM or IEEE float formats. The bounded FIFO owns each queued
`WAVEHDR` and tracks `WHDR_PREPARED`, `WHDR_INQUEUE` and `WHDR_DONE`. Output
supports pause, restart, reset, stereo volume, and A/W error text. Input
supports add-buffer, start, stop and reset, with byte counts for returned
capture buffers. The reference clock converts to bytes, samples or milliseconds.
The stereo mix uses sample-and-hold conversion with a fractional frame carry.
Each device carries an absolute 48 kHz output-frame index, so a staggered
start contributes at its elapsed position in the common period and overlapping
streams sum at the same index. The pending output timeline retains at most one
second of sample entries. At other source rates, held output is generated after
a complete source frame has elapsed. A sample whose earlier held interval has
already been drained is discarded, while the source position retains its exact
fractional clock.

Function notifications execute Win64 guest callbacks through cooperative
callback tasks. Completion can wake a blocked guest through an event or enqueue
the documented window/thread messages. A callback's function target must be
executable guest memory. The guest can own up to 64 prepared headers per
handle, 1 MiB per queued buffer and 16 live device handles. Hardware timing, waveform loops in headers,
and physical device enumeration are outside the supported profile. The
existing multimedia timer/joystick and MIDI/auxiliary count behavior is
unchanged.

## RIFF and MMIO

`mmioOpenA/W` opens read-only files from the synthetic guest drive or a bounded
caller-provided memory buffer. The memory procedure also supports the bounded
read/write mode for cursor and buffer information, with no host file writes.
Custom I/O procedures are refused. `mmioDescend` and `mmioAscend` navigate
RIFF/LIST chunks, enforcing declared parent extents, even-byte padding and a
32-level depth bound. `mmioRead`, `mmioSeek`, `mmioGetInfo`, `mmioSetInfo`,
`mmioAdvance` and A/W FOURCC conversion validate guest ranges and parameters.
A stream is at most 16 MiB, with at most 16 open MMIO handles. Truncated or
malformed chunk declarations fail with `MMIOERR_CHUNKNOTFOUND`.

## Verification

The original [PE32+ witness](../../fixtures/pe/dsound-winmm-audio/entry.c)
exercises enumeration, COM control and reference lifetimes, a shared ring
and wraparound lock, deferred spatial controls, parameter-object access,
play/stop notifications, headless loopback PCM and a VFS WAVE file played
through the waveform FIFO. The host harness checks known-answer PCM and
engine/quantum parity. Additional runtime tests cover waveform capture,
callback messages, malformed pointers, formats and descriptors, and MMIO
navigation. The Rust core tests run deterministic malformed-input corpora
and compare independent Python-derived numerical vectors for volume, pan,
ring layout, Doppler, cone/distance attenuation, echo, center EQ gain and
nested RIFF extents.

Reproduce the local checks from the workspace root on Apple Silicon:

```sh
python3 crates/dsound/tests/dsound_oracle.py --check
cargo test --locked -p xenora-dsound
cargo test --locked -p xenora-loader --test guest_dsound_winmm --test runtime_dsound_winmm --test winmm --test guest_audio_stream
cargo test --locked -p xenora-loader --lib services::dsound::tests
cargo test --locked -p xenora-loader --lib staggered_wave_outputs_align_to_absolute_periods
./fixtures/pe/dsound-winmm-audio/build.sh --check
```

Local verification on Apple M1 Max (macOS 27.2.1, Rust 1.100.0) passed
27 Rust core/oracle/RIFF tests, 19 loader integration tests and six selected
loader module tests. One existing native CoreAudio test was ignored because
it requires an available physical output device. The deterministic corpora
exercise 16,384 buffer-state operations, 30,000 malformed notification and
effect operations, 10,000 RIFF inputs and 10,000 guest audio descriptors.
Independent code and numerical review identified cursor-boundary, effect and
clock-alignment defects which were corrected and the relevant binary tests
rerun. Native executable architecture and linked libraries were checked with
`file`, `lipo` and `otool`.

The witness uses original guest bytes and synthetic input. Windows binary
comparison, physical output and microphone capture, Xbox hardware execution
and commercial game compatibility remain unverified. Independent maintainer
acceptance is pending.

## Public references

- Microsoft Learn, [IDirectSound8](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee418035(v=vs.85)), [IDirectSoundBuffer8](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee418055(v=vs.85)) and [Lock](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee418073(v=vs.85)).
- Microsoft Learn, [IDirectSoundNotify8](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee418244(v=vs.85)), [SetNotificationPositions](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee418245(v=vs.85)), and [duplicate buffers](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee418041(v=vs.85)).
- Microsoft Learn, [3D listener settings](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee418020(v=vs.85)), [3D buffer settings](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee417982(v=vs.85)) and [DirectSound effect GUIDs](https://learn.microsoft.com/en-us/previous-versions/windows/desktop/ee416770(v=vs.85)).
- Microsoft Learn, [mmeapi.h](https://learn.microsoft.com/en-us/windows/win32/api/mmeapi/), [waveOutWrite](https://learn.microsoft.com/en-us/windows/win32/api/mmeapi/nf-mmeapi-waveoutwrite), and [mmioDescend](https://learn.microsoft.com/en-us/windows/win32/api/mmiscapi/nf-mmiscapi-mmiodescend).
