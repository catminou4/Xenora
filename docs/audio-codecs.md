# Standalone audio codecs

`crates/audio-codecs` is a library crate named `xenora-audio-codecs`. It holds
the audio codecs and signal processing that the guest audio path needs, written
in safe Rust with no dependencies. It reads byte buffers and sample slices
only: it does not touch guest memory, files, devices or threads.

The crate is not yet called by `xenora-loader`, `xenora-xaudio2` or
`xenora-audio`. Adding it changes no guest-visible behaviour.

## Public sources

| Area | Source |
| --- | --- |
| µ-law and A-law tables, bias, bit order | ITU-T Recommendation G.711 (1988) |
| `WAVEFORMATEX`, `ADPCMWAVEFORMAT`, block framing, adaptation tables | Microsoft, *Multimedia Data Standards Update*, April 1994 |
| `WAVE_FORMATEXTENSIBLE`, `SubFormat` GUIDs, `dwChannelMask` | Microsoft Learn, `WAVEFORMATEXTENSIBLE` |
| ADPCM step and index tables | IMA/DVI ADPCM recommended practices, reproduced by the Microsoft update |
| Resampler design and mixing weights | This project's own documented design |
| FLAC container, frame, subframe and CRC rules | RFC 9639, *Free Lossless Audio Codec* (December 2024) |
| Ogg pages, lacing, granule, CRC-32 | RFC 3533, *The Ogg Encapsulation Format Version 0* |
| Vorbis I headers, codebooks, floors, residues, coupling, MDCT and windows | Xiph.Org, *Vorbis I Specification*, sections 2 to 10 |
| MD5 signature | RFC 1321, *The MD5 Message-Digest Algorithm* (1992) |

## Modelled behaviour

### Linear PCM (`pcm`)

`SampleEncoding` covers unsigned 8-bit with a 128 silence offset, signed
16-bit, packed signed 24-bit, signed 32-bit and IEEE binary32. Decoding returns
normalised `f32` samples; encoding clamps to full scale, rounds half away from
zero and refuses non-finite input. Every 16-bit and 8-bit code survives an
encode/decode round trip exactly.

`WaveFormat::parse` reads a `PCMWAVEFORMAT`, `WAVEFORMATEX`, `ADPCMWAVEFORMAT`
or `WAVEFORMATEXTENSIBLE` header. A `WAVEFORMATEXTENSIBLE` header must use the
standard PCM or IEEE-float `SubFormat` GUID, a `dwChannelMask` with one bit per
channel, and equal valid and container bit widths. Unknown tags and foreign
GUIDs are reported as `Unsupported`; inconsistent block alignment, channel
mask or extension size are reported as `Format`.

### G.711 (`g711`)

`encode_mulaw`, `decode_mulaw`, `encode_alaw` and `decode_alaw` implement the
ITU-T tables for 16-bit linear input. The encoder shifts to the 14-bit µ-law or
13-bit A-law domain, clips at the outer segment and applies the documented bit
inversion. Decoding uses the segment expansion and bias arithmetic. Both
directions are bit exact against the independent oracle for all 256 codes and
all 65,536 input values.

### ADPCM (`adpcm`)

IMA/DVI ADPCM (`0x0011`) uses a four-byte header per channel and four-byte data
words taken round-robin across the channels, with the low nibble first. The
step index is clamped to 0..=88 and the tables are the fixed 89-entry step and
16-entry index tables.

Microsoft ADPCM (`0x0002`) uses seven-byte headers per channel that store every
predictor byte, then every 16-bit step, then `iSamp2` and `iSamp1`. The data is
a bit string in groups of `4 * channels` bits, most significant nibble first,
so one stereo byte holds both channels of one frame. The seven standard
predictor pairs and any seven-pair table from the format header are accepted.

Both codecs provide block encoders and decoders:

- The encoders search the IMA step table for the best initial index and select
  the initial Microsoft ADPCM step from the mean sample difference. These are
  encoder heuristics; the format does not define them, and only the written
  codes matter.
- Microsoft ADPCM clamps only the lower step bound in the specification. This
  model saturates the step at 2^40 so a crafted block cannot overflow the
  arithmetic. The bound is documented in the source; no conforming encoder
  approaches it.
- Wrong block lengths, out-of-range step indices, predictor indices below the
  table or steps below 16 are refused with explicit errors.

Local measurements on sine waves, from `cargo test -- --nocapture`: IMA ADPCM
reaches 43.7 to 46.0 dB signal-to-noise ratio and Microsoft ADPCM 35.5 to
36.6 dB for one and two channels. These are properties of this encoder
heuristic, not of the codecs.

### Resampling (`resample`)

`Resampler` is a Kaiser-windowed, polyphase sinc filter for any rate pair from
1000 Hz to 768000 Hz. It stores 256 phases with linear interpolation between
them, normalises each phase to unity gain and widens the kernel when
downsampling. The module documentation states the exact design.

The filter is non-causal, so a streaming caller pushes input before it pulls
output and sees `half_width` samples of look-ahead latency. `finish` drains the
tail with zero padding up to `expected_output_frames`. The output depends only
on absolute source positions, so pushing one chunk or many chunks gives
bit-identical output; a test checks that for three rate pairs.

Local measurements: a 1 kHz tone at 0.5 amplitude keeps 84.7 to 90.3 dB
signal-to-noise ratio over four rate pairs, and the largest deviation from the
oracle's exact-position kernel is about 2e-6.

`InterleavedResampler` runs one resampler per channel for one to eight
interleaved channels.

### Channel mixing (`mix`)

`ChannelLayout` covers mono, stereo, 5.1 (`0x3F`) and 7.1 (`0x63F`), and
`ChannelLayout::from_mask` maps a `dwChannelMask` to one of them. The matrix
rules are:

| From | To | Rule |
| --- | --- | --- |
| mono | stereo, 5.1, 7.1 | copy to front left and right |
| stereo | mono | half of the sum |
| stereo | 5.1, 7.1 | front left and right only |
| 5.1 | stereo | left = FL + 0.707·FC + 0.707·BL, right = FR + 0.707·FC + 0.707·BR, LFE dropped |
| 5.1 | 7.1 | identity for the first six channels |
| 7.1 | 5.1 | back channels add 0.707·side channels |
| 7.1 | stereo | as 5.1, with the side pair at 0.354 |
| 7.1 | mono | the stereo rule, averaged, with weights normalised |

There is no automatic gain normalisation; a caller that needs a quieter
downmix scales the result. The weights are this project's documented choice,
not a measurement of any Windows mixer.

### FLAC decoding (`flac`)

`FlacDecoder` is a streaming decoder for RFC 9639. `push` appends bytes,
`decode_next` returns one decoded frame at a time, `samples` returns the
interleaved PCM of that frame and `finish` reports a stream that ends inside a
unit. The stage machine accepts the marker, the metadata and the frames in
chunks of any size; feeding one byte at a time gives the same PCM and the same
frame boundaries as a single push, which a test checks for every oracle stream.

Covered details:

- **Metadata.** The `fLaC` marker is required. The first block must be
  STREAMINFO and there must be only one. Every STREAMINFO field is exposed: the
  minimum and maximum block size, the minimum and maximum frame size, the
  sample rate, the channel count, the bit depth, the total sample count and the
  MD5 signature. Padding, application, seek table, Vorbis comment, cuesheet,
  picture and reserved blocks are parsed, with the seek points kept in strictly
  increasing order with the placeholders last, the comment vendor and fields
  kept as UTF-8, and the cuesheet catalog, lead-in, CD flag, tracks, ISRC and
  indices kept. Block type 127 is refused and the last-block flag ends the
  metadata section.
- **Frame headers.** The 14-bit sync code `0x3FFE` and the reserved bit are
  validated. Fixed blocking uses a frame number of at most 31 bits and variable
  blocking a sample number of at most 36 bits; both are decoded with
  minimal-length and continuation-byte checks, and the coded number must equal
  the frame counter or the sample counter. The block size comes from codes 0 to
  15, including the 8-bit and 16-bit forms, and the block size 65536 is refused.
  The sample rate comes from the header table, the 8-bit kHz, the 16-bit Hz and
  the 16-bit 10 Hz forms, or falls back to STREAMINFO when the field is zero.
  The bit depth must match STREAMINFO.
- **CRC.** CRC-8 over the header bytes and CRC-16 over the whole frame are
  computed with the RFC polynomials; either mismatch is an error.
- **Subframes.** CONSTANT, VERBATIM, FIXED for orders 0 to 4 and LPC for orders
  1 to 32 with 1 to 15 coefficient bits and a non-negative shift are decoded.
  Rice partitions use the 4-bit and 5-bit parameter forms, escaped partitions
  and every partition order. Wasted bits are applied per subframe and the
  reduced value is range checked against the declared depth before the shift
  back.
- **Channels and depths.** One to eight independent channels, plus the
  left/side, side/right and mid/side assignments, are combined into interleaved
  `i32` output. Bit depths 4 to 32 are accepted, including 12-bit and 20-bit
  streams; the side channel of a 32-bit stream needs 33 bits internally.
  Decoded samples are range checked against the STREAMINFO depth.
- **Memory.** The decoder keeps one input buffer, discards consumed bytes and
  compacts above 64 KiB, and reuses per-frame channel, residual and output
  buffers. No allocation happens per sample and nothing grows with the number of
  frames.

Deliberate limits: the decoder does not verify the STREAMINFO MD5 itself, the
picture payload is length checked but not retained, and the seek table is
validated but not used, because the decoder only moves forward through pushed
bytes. There is no RIFF or Ogg container reader and no FLAC encoder in this
crate. The MD5 check lives in `tests/flac_files.rs`, which needs local files.


### Ogg container and Vorbis I decoding (`ogg`, `vorbis`)

`ogg::PacketReader` reads RFC 3533 pages: the capture pattern, version, header
type, granule position, serial and sequence numbers, the CRC-32 and the lacing
table. It joins packet fragments across pages. A beginning-of-stream page with
a different serial number after an end-of-stream page starts a new logical
stream: the reader resets the page sequence and the partial packet, and keeps
the serial number of the new link. A serial change before the old stream ends,
a new beginning-of-stream page inside a stream, a page after the end of its
stream, a sequence gap, an end-of-stream page that ends inside a packet, and a
continued page with no earlier packet are refused.

`vorbis::VorbisDecoder` decodes a Vorbis I stream. It reads the identification,
comment and setup headers; codebooks with ordered, unordered and sparse
codeword lists and lookup types 1 and 2; floor types 0 and 1: floor 0 with
the setup fields, amplitude and VQ coefficient chain and the LSP curve of
section 6.2, and floor 1 with the line prediction and integer line drawing of
section 7.2.4; residue formats 0, 1 and 2; the
square polar channel coupling; the floor and residue product; the inverse MDCT
with the lapping window of section 4.3.1 and the overlap-add of section 4.3.8;
and it returns interleaved 16-bit PCM in the stream channel order of section
4.3.9. Each logical stream is trimmed to the granule position of its own
end-of-stream page. In a chained physical stream each link gets fresh codec
state and its own three headers; the PCM of the links is concatenated in
physical-stream order. `VorbisDecoder::chain_infos` reports the sample rate and
channel count of every link, and `VorbisDecoder::chain_frames` reports each
link's trimmed frame count. Codewords follow the "lowest free codeword of its
length, in entry order" rule of section 3.2.1.

Limits: chained logical streams are accepted only when a beginning-of-stream
page with a new serial number follows the end-of-stream page of the previous
link. Multiplexed or interleaved logical streams are refused: the decoder does
not demultiplex concurrent streams. Chained links may differ in sample rate or
channel count, so the caller must use `chain_infos` to interpret the
concatenated PCM. The committed chain vector is a synthetic two-link Vorbis
stream (mono 44100 Hz, then stereo 48000 Hz) that decodes to silence; it checks
the container, per-link state reset, header scoping and granule trimming, not
codec audio content. No known encoder
after Xiph.Org's beta 4 writes floor 0, so no real floor 0 stream was found:
floor 0 is checked by synthetic odd- and even-order curves and a packet over a
codebook, all derived from section 6.2. One to eight channels are verified;
above six channels the comparison uses `ogg123`, because `oggdec` 1.4.3 cannot
write a valid multichannel WAVE.


### MIDI files, SoundFont banks and synthesis (`midi`, `sf2`, `synth`)

`midi::parse` reads a Standard MIDI File 1.0: the `MThd` header with format 0,
1 or 2, the metrical or SMPTE tick division, and every `MTrk` chunk with
its variable-length delta times, running status, channel messages, system
exclusive payloads and meta events. `.tempo_map()` collects the tempo events and starts from 120 beats
per minute; `samples_at` turns a tick into a sample position for a rate;
`.merged()` returns every track as one tick-ordered event list and places a
release before a start on the same tick. The header division is either
metrical, in ticks per quarter note, or SMPTE, in frames per second and ticks
per frame. SMPTE timing ignores the tempo map; -29 frames per second is the
30000/1001 drop-frame rate, and any other negative frame rate is refused.

`sf2::SoundFont::parse` reads a SoundFont 2.01 bank: the `RIFF`/`sfbk` form,
the `INFO` text, the `sdta` sample pool as 16-bit values with the optional
`sm24` low bytes of 24-bit samples, and the `pdta` hydra `phdr`, `pbag`, `pgen`,
`pmod`, `inst`, `ibag`, `igen`, `imod` and `shdr` records. It flattens the
preset tree into playable regions and applies the documented rules:
instrument generator values are the base; preset values add to the attenuation,
pan, coarse and fine tune, the volume envelope times and sustain level, the
key-number hold and decay scaling and the scale tuning (section 8.5); and a
region needs the key and the velocity to fall inside both the preset range and
the instrument range. A pool sample is `smpl + sm24/256` in 16-bit units, so a
16-bit bank keeps its values and a 24-bit bank keeps its low eight bits. The
`sm24` chunk is ignored, as the specification requires, when `ifil` is older
than 2.04, when `smpl` is absent and when its size is not one byte per sample
(plus one byte for an odd count); the bank then plays `smpl` alone.
`SoundFont::find` returns a preset by bank and program.

`synth::Synth` renders a bank with MIDI events. Its own documented design uses
four-point Catmull-Rom interpolation with the loop neighbours wrapped, gain
`10^(-attenuation/200)` after the modulators, equal-power panning, bank 128 on
channel 9, and a 16-bit interleaved stereo output. `render_smf` applies every
event at its tick.

#### Default modulators

The synthesiser implements exactly the ten default modulators of sections
8.4.1 to 8.4.10, in that order, and no others:

| Section | Source | Destination | Amount | Secondary source |
| --- | --- | --- | --- | --- |
| 8.4.1 | 0x0502, velocity, negative unipolar concave | initial attenuation (48) | 960 cB | none |
| 8.4.2 | 0x0102, velocity, negative unipolar linear | initial filter cutoff (8) | -2400 cents | 0x0D02, negative unipolar switch on velocity |
| 8.4.3 | 0x000D, channel pressure, positive unipolar | vibrato LFO to pitch (6) | 50 cents | none |
| 8.4.4 | 0x0081, CC1, positive unipolar | vibrato LFO to pitch (6) | 50 cents | none |
| 8.4.5 | 0x0587, CC7, negative unipolar concave | initial attenuation (48) | 960 cB | none |
| 8.4.6 | 0x028A, CC10, positive bipolar | pan (17) | 1000 tenths of a percent | none |
| 8.4.7 | 0x058B, CC11, negative unipolar concave | initial attenuation (48) | 960 cB | none |
| 8.4.8 | 0x00DB, CC91, positive unipolar | reverb send (16) | 200 tenths of a percent | none |
| 8.4.9 | 0x00DD, CC93, positive unipolar | chorus send (15) | 200 tenths of a percent | none |
| 8.4.10 | 0x020E, pitch wheel, positive bipolar | initial pitch (51) | 12700 cents | 0x0010, pitch-wheel sensitivity |

Three printed entries have errors that the implementation resolves from the
section text: 8.4.1 says "MIDI key number" but its source enumeration is
velocity; 8.4.5 prints 0x0582, which indexes velocity, where 0x0587 indexes
CC7; and 8.4.6 prints "Initial Attenuation" as the destination where its title
and text describe pan. Section 8.4.2 prints 0x502 as the secondary source but
annotates it type 3; type 3 is 0x0D02, and that switch is what produces the
2.01 step at velocity 64/63, so 0x0D02 is used. No entry lists CC1 or channel
pressure as a source for `vibLfoFreq` (generator 24): sections 8.4.3 and 8.4.4
route both to the vibrato depth (destination 6), and the generator summary in
section 8.1.3 gives generator 24 the rate. The table also has no volume-envelope
or pan-envelope modulator: the volume envelope is generators 33 to 40, and pan
is generator 15 plus 8.4.6.

A region modulator with the same source, destination, amount source and
transform as a default replaces it; any other region modulator adds. A preset
modulator adds its amount to an identical instrument modulator and otherwise
appends (section 9.5). Effect-send destinations 15 and 16 are summed but reach
no effects bus, so they are inaudible here.

Sources use the mappings of section 9.5.3 and the 8.4 text: MIDI controllers
and channel pressure divide by 128 (so 127 is 127/128), velocity and key divide
by 127, the pitch wheel by 16384 and the pitch-wheel sensitivity by 128. The
source curve is selected by the type bits of section 8.2.4: linear is `x`,
concave is `1-(1-x)^2`, convex is `x^2`, and the switch is 0 before `x = 0.5`
and 1 from there. The direction bit then complements the result, so a negative
unipolar concave default (the 8.4.2 and 8.4.5 to 8.4.8 entries use it) becomes
`(1-x)^2`, the amplitude-squared shape the specification's glossary names.
This is a documented deviation: the printed concave expression is a logarithmic
decibel shape that does not normalize to the full amount, and it is unbounded
at the source minimum, while the quadratic form keeps the amount at the mini-
mum. Transform 0 is linear and transform 2 is the absolute value; other
transforms and source types are ignored. Polyphonic pressure (source 10) is not
tracked and reads zero.

#### Volume envelope

The volume envelope has the six phases of section 9.1.7 and is driven by
generators 33 to 40. Delay 33 holds zero gain; attack 34 rises linearly in
amplitude, as its "convex" definition requires; hold 35 stays at full gain;
decay 36 raises the attenuation by 1000 cB over the decay time, a constant
decibel change per unit time, until the sustain level; sustain 37 holds that
attenuation in centibels; release 38 raises the attenuation from the value at
note off by 1000 cB over the release time, then the voice stops at the 96 dB
floor (section 9.1.7). Every time is `2^(timecents/1200)` seconds. The hold and
decay timecents are scaled by key as `timecents + (60 - key) * keynumToVolEnvHold`
and `... * keynumToVolEnvDecay` (generators 39 and 40), so the time at key 60 is
unchanged. At the default values (delay, attack, hold, decay and release
-12000, sustain 0) the envelope is a roughly 1 ms delay, a 1 ms attack and a
sustained full level. Section 8.4 lists no velocity-to-envelope-time
default modulator, so velocity does not scale these times.

#### Filter and interpolation

Each voice passes through a two-pole resonant low-pass at
`8.176 * 2^(initialFilterFc/1200)` Hz with `Q = 10^(initialFilterQ/20)` and a
DC gain of `10^(-initialFilterQ/200)`. The specification defines the units and
the two-pole response, not a topology; the implementation uses an RBJ biquad.
Q is clamped to 25 (and to 240 cB) so the section stays stable at 96 kHz; a
unit test renders a high-Q, near-Nyquist voice there and checks that the output
stays bounded. A cutoff at or above 0.45 of the output rate bypasses the
filter, and the oscillator uses Catmull-Rom four-point interpolation with the
loop neighbours wrapped.

`tests/voice_oracle.py` parses the same banks, implements the default and
explicit modulators, the biquad, the resampler and the six-phase envelope
independently, and writes the expected PCM. `tests/voice.rs` matches it at one
LSB and checks that the explicit CC1 modulator, the default CC1 depth
modulator, the filter and the interpolation each change the output, and that
the nearest-sample render differs from Catmull-Rom; a separate constant-sample
vector checks the delay, attack, hold, decay, sustain and release levels at
fixed frames, so deleting their timing fails. The `voice_preset.sf2` vector
puts a preset modulator identical to the instrument one (amounts 30 and 30 sum
to 60, which differs from the 50-cent default) and a preset attack generator
(1200 cents) in the preset zone; the PCM comparison fails if the preset amount
replaces instead of adds, if both regions are ignored and the 50-cent default
returns, or if the preset attack is ignored. A second open-filter bank carries
the same CC1 modulator as the filtered bank, so the filter comparison cannot
pass or fail because of the pitch modulation. A unit test also renders a high-Q voice at 96 kHz,
and another checks that generator 24 advances the vibrato phase at its own
rate.

Limits: no reverb or chorus bus, no modulation envelope (generators 25 to 32),
no LFO delay or modulation LFO, no generator 46/47 key or velocity override, no
RPN 0 parsing (the sensitivity setter defaults to two semitones), no polyphonic
pressure, and no sample-rate conversion beyond the pitch step. The synthesiser
is a reference for correctness, not a production instrument.


## The loader `msacm32` service

`crates/loader/src/services/acm.rs` exposes the documented Audio Compression
Manager surface to guest code: `acmGetVersion`, `acmMetrics`, the driver
functions, `acmFormatSuggest`, `acmStreamOpen`, `acmStreamClose`,
`acmStreamSize`, `acmStreamMessage`, `acmStreamPrepareHeader`,
`acmStreamUnprepareHeader` and `acmStreamConvert`. Enumeration and detail
functions that would need a guest callback or a driver table answer
`MMSYSERR_NOTSUPPORTED` (8); the failure contracts of the implemented calls
follow `MSACM.H` (`MMSYSERR_INVALPARAM` 11, `MMSYSERR_INVALHANDLE` 5,
`MMSYSERR_INVALFORMAT` 13, `ACMERR_UNPREPARED` 514).

Streams convert linear PCM, IEEE float, `WAVE_FORMAT_EXTENSIBLE`, µ-Law, A-Law,
IMA ADPCM and Microsoft ADPCM through `xenora-audio-codecs`, with the polyphase
resampler and the speaker-layout mixer between them. The stream keeps its
filter state, its decoded frames and its partial block between calls, so
several conversions produce the same bytes as one conversion. `acmStreamSize`
computes the destination size from the same block arithmetic.

The service is registered in `crates/loader/runtime/services.txt` and the
generated `crates/loader/src/runtime_table.rs`, so a PE that imports
`msacm32.dll` binds to it. The G.711 expectations in
`crates/loader/tests/runtime_acm.rs` come from `tests/acm_oracle.py`, which
derives them from the ITU-T G.711 tables, and the IMA ADPCM vectors in
`tests/vectors/acm_ima.txt` come from `tests/acm_oracle.py`, which implements
the published IMA step and index tables, the four-byte block preamble and the
low-nibble-first order on its own. Nine guest-PE tests drive the service
through the import table and pass: µ-Law and A-Law against the oracle, IMA
ADPCM split into blocks against one call, a Microsoft ADPCM round trip, 44.1 to
48 kHz resampling at 45 dB SNR or more, `WAVE_FORMAT_EXTENSIBLE` and IEEE float
in both directions, format negotiation, `acmStreamSize` against the bytes a
conversion writes, and the `WAVE_FORMAT_CS_IMAADPCM` tag.

`mmreg.h` gives tag `0x0039` the name `WAVE_FORMAT_CS_IMAADPCM` and documents
it as IMA ADPCM; the campaign lists it as `WAVE_FORMAT_IMS`. The service
accepts it as a second IMA tag, `acmFormatSuggest` proposes a 256-byte block of
505 frames for it with `nSamplesPerBlock` in the header extension, and both the
encoder and the decoder use the same IMA block code as tag `0x0011`. No
Windows comparison was made.

## Independent oracle

`tests/codecs_oracle.py` re-derives every expectation from the published tables
and formulas. It does not call the Rust code. It prints:

- the decoded value of all 256 G.711 codes and the encoding of all 65,536
  input values, for both laws;
- encode and decode vectors for the five linear encodings;
- six ADPCM blocks, including adversarial headers, with their decoded samples;
- the input and expected output of six resampling rate pairs, evaluated at the
  exact fractional positions instead of from the Rust phase table.

`tests/oracle.rs` compares Rust against that output. `tests/codecs.rs` holds the
behavioural tests that need no Python: published G.711 signature values,
round trips, refusals, resampler invariants and mixing weights.

`tests/flac_oracle.py streams` is a second independent implementation: it
builds the FLAC bitstreams itself, with its own bit writer, CRC-8, CRC-16,
Rice coder, subframe encoder, metadata builders and PCM generator, and prints
34 cases with their expected samples. It never runs the Rust decoder and never
reads libFLAC, the `flac` tool or FFmpeg. It covers every subframe type, LPC
orders 1 to 32, wasted bits present and absent, the 12-, 16-, 20-, 24- and
32-bit depths, rates from 8000 Hz to 192000 Hz plus the kHz, Hz, 10 Hz and
STREAMINFO-fallback forms, one to eight channels, all four channel
assignments, block sizes 192, 576 and 65535, a fixed-block-size stream with a
short final frame, variable blocking, Rice partition orders 1 and 2, an escaped
partition, the metadata block types 0 to 6 and 42, and five corrupt or
truncated streams. `tests/flac.rs` compares the decoder output, the block
boundaries, the STREAMINFO fields and the metadata against that output, and
checks that the corrupt cases return `Format` or `Truncated` errors.

`tests/flac_files.rs` is the check against FLAC files that this repository did
not produce. It reads the paths in `XENORA_FLAC_FILES` (files or directories)
and, for each file, decodes it and compares the MD5 of the decoded PCM with the
signature the encoder wrote into STREAMINFO, using an MD5 written from RFC 1321
in the test code. When a `.wav` file with the same name sits next to the FLAC
file, the decoded PCM must also equal that source. When `/usr/bin/afconvert`
exists, the PCM is also compared with Apple's own FLAC decoder, sample for
sample. The test prints a skip line and returns when the variable is unset,
because the fixture files must not be committed.

## Verification status

Local run on Apple Silicon (macOS, `aarch64-apple-darwin`) on 2026-12-08:

- `cargo test -p xenora-audio-codecs`: 18 behaviour tests, 6 FLAC tests, 2
  real-file tests and 5 oracle tests passed.
- The FLAC tests decode all 29 valid oracle streams bit-exactly, decode each
  of them again one byte at a time with identical PCM and frame boundaries, and
  report the five corrupt streams without a panic.
- `tests/flac_files.rs` decoded 30 tracks of a commercial soundtrack that was
  already installed on the machine, 29 at 24-bit and one at 16-bit, all
  44.1 kHz stereo with a 4096-sample block size, 307,454,737 samples in total.
  Every track matched the MD5 signature written by its encoder into STREAMINFO,
  and every track matched Apple's own FLAC decoder through `afconvert`, sample
  for sample. The music files are local-only and are not in this repository.
- 22 further bitstreams came from a second, independent encoder: the pure-Rust
  `flacenc` 0.2.7 command-line tool, built in a scratch directory under `/tmp`
  and never added to `Cargo.toml`. The sources were WAVE files synthesised by a
  local script, and every file was first checked to encode that source without
  loss. Together they cover 8-, 16- and 24-bit depths, 1, 2, 3, 5, 6 and 8
  channels, rates 8000, 11025, 16000, 22050, 44100, 48000, 88200 and 96000 Hz,
  block sizes 32, 64, 192, 240, 377, 576, 1000, 1508, 2304, 4096, 4608 and
  32767, the CONSTANT, VERBATIM and FIXED 0 to 4 subframes, LPC orders 1, 6, 8,
  10, 12, 20 and 24, and the independent, left/side, side/right and mid/side
  assignments. All 22 decoded bit-identically to their source WAVE file and
  matched the encoder's STREAMINFO MD5. Apple's decoder agreed on 17 of them;
  it refused the three 8-bit files and the files with a 32- or 64-sample block.
- Ogg and Vorbis: 17 unit tests cover the page CRC, the packet assembly across
  pages and lacing, the canonical codewords of all three codeword lists, the
  lapping windows, the inverse MDCT against a direct sum, and the floor curve
  rendering. `tests/vectors/vorbis.txt` is generated by the separate Python
  script `tests/vorbis_oracle.py`, which recomputes each value from the
  specification text and shares no code with the crate.
- Vorbis against an independent decoder: 54 real streams produced by `oggenc`
  (Xiph libvorbis, installed with `brew install vorbis-tools` and never part of
  the build) and decoded with `oggdec` from the same package were compared
  sample by sample. They cover rates 8000, 11025, 16000, 22050, 32000, 44100,
  48000, 88200 and 96000 Hz, one, two, three, four, five and six channels, and
  qualities 0, 3, 6 and 10, plus a 269188-frame stereo music track. Every stream
  matched with a peak difference of 1 and an RMS difference below 0.07 LSB;
  the synthetic click stream matched exactly. Above two channels the reference
  writes the WAVE speaker order, so the test matches each decoded channel with
  the reference channel that carries the same signal before comparing.
- Vorbis with seven and eight channels: streams encoded by `oggenc` from
  generated multitone sources at 44.1 kHz, qualities 0, 3, 6 and 10, and
  eight-channel streams at 48 and 96 kHz, matched `ogg123 -d wav` from the same
  package with a peak difference of 1 LSB and an RMS difference at or below
  0.041 LSB. `oggdec` 1.4.3 was not used for these: its seven- and eight-channel
  WAVE output reaches full scale and matches no source channel.
- MIDI, SoundFont and synthesis: the separate Python script
  `tests/synth_oracle.py` builds a SoundFont 2.01 bank and a Standard MIDI File
  byte by byte from the two specifications, parses both back with its own
  readers, and writes the PCM its own renderer expects to
  `tests/vectors/synth.txt`. The Rust test `tests/synth.rs` reads the same two
  files with this crate and compares the two renderings: same length, peak
  difference at or below 2 LSB and RMS difference below 0.5 LSB over 3000
  stereo frames at 4000 Hz. A second bank carries an `sm24` chunk with
  non-zero low bytes, and the script writes its expected PCM to
  `tests/vectors/synth24.txt` from `smpl + sm24/256`. The bank declares version
  2.04, the same test compares both banks, and the two renderings differ in 500
  samples; a copy that declares 2.01 ignores the chunk and renders exactly like
  the 16-bit bank. A third MIDI file uses the SMPTE division at 25 frames per
  second and 40 ticks per frame; its expected PCM ignores the tempo map, and
  the same test compares it and asserts that 1000 ticks are one second. A
  fourth file uses -29 frames per second (30000/1001) with 25 ticks per frame
  and its note off at tick 750, so the PCM itself distinguishes the drop-frame
  rate from 30 frames per second. The Rust unit tests also cover the running
  status, the tempo map, the release ordering, the SMPTE division and all four
  frame rates, the RIFF walk, the generator ranges and offsets, and the
  envelope and gain formulas.
- `cargo clippy -p xenora-audio-codecs --all-targets -- -D warnings` and
  `cargo fmt -p xenora-audio-codecs -- --check`: no findings.
- The test binaries are `Mach-O 64-bit executable arm64`; the crate has no
  dependency and no `unsafe`.

Not done and not claimed:

- No comparison with Windows `msacm32`, DirectSound, XAudio2 or WASAPI output.
- No Xbox or commercial game execution.
- Apple's own FLAC reader decoded 47 of the 52 checked streams. It refused all
  three 8-bit streams and the two streams with a 32- or 64-sample block, and it
  also refused `flacenc` output whose last frame is shorter than the block size.
  Those streams rest on the source comparison and the STREAMINFO MD5.
- The independent encoder produces block sizes from 32 to 32767 only, so the
  65535 block size, 12-bit, 20-bit and 32-bit depths, LPC orders 25 to 32, and
  wasted bits are still covered only by the RFC-derived oracle. The encoder's
  own output was also lossy for some block-size choices (it replaced samples
  after the first 8192 bytes with silence); those variants were discarded by
  comparing the source MD5 with STREAMINFO before use.
- No comparison with libFLAC, FFmpeg or the `flac` tool was made, because none
  of them is installed and `afconvert` cannot write FLAC on this machine:
  its FLAC writer produces a file that it cannot reopen.
- No MIDI or SoundFont writer, and no RIFF reader in this crate.
- The seven- and eight-channel reference streams come from `ogg123 -d wav`
  and are generated locally; none is committed.
- Floor 0 has no real encoder fixture; it is checked by synthetic curve and
  packet vectors derived from section 6.2.3.
- No Vorbis encoder is provided; the crate decodes only.
- No independent reviewer has accepted this component.

## Commands

```sh
cargo test -p xenora-audio-codecs
cargo clippy -p xenora-audio-codecs --all-targets -- -D warnings
cargo fmt -p xenora-audio-codecs -- --check
python3 crates/audio-codecs/tests/codecs_oracle.py g711
python3 crates/audio-codecs/tests/flac_oracle.py streams
# Local-only, needs real FLAC files that are not in this repository:
XENORA_FLAC_FILES=/path/to/album cargo test -p xenora-audio-codecs --release \
    --test flac_files -- --nocapture
# Ogg Vorbis: the container and numeric vectors regenerate with Python alone,
# the real streams need the external `oggenc`, `oggdec` and, above six
# channels, `ogg123` tools:
python3 crates/audio-codecs/tests/vorbis_oracle.py
XENORA_VORBIS_FILES=/tmp/vorbisfix/src cargo test -p xenora-audio-codecs --release --test vorbis

# Local-only second encoder for extra parameters, never a crate dependency:
cargo install flacenc-bin --root /tmp/flacenc-tool
```

The oracle tests need `python3`; they fail, rather than skip, when it is
missing.
