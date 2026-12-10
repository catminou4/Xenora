<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# X3DAudio spatialization, IMA-ADPCM and the XAPOFX effects

This document describes the bounded implementation of the X3DAudio spatial
math library (`x3daudio1_7.dll`), the IMA-ADPCM wave codec and the three
XAPOFX effects (`FXEQ`, `FXEcho`, `FXMasteringLimiter`) behind
`xapofx1_5.dll!CreateFX`. Everything is written from the public Microsoft
Learn `x3daudio.h` and `xapofx.h` documentation and the public Microsoft
Multimedia Data Standards Update for the IMA/DVI ADPCM block format. No
leaked or confidential material was used.

## What is implemented

### IMA-ADPCM (`WAVE_FORMAT_IMA_ADPCM`, `0x0011`)

`crates/xaudio2/src/format.rs` decodes mono and stereo IMA-ADPCM blocks:

- strict validation of the `WAVEFORMATEX` fields: the block alignment must
  satisfy the documented relation
  `block_align = 4 * channels * (1 + ceil((samples_per_block - 1) / 8))`,
  `samples_per_block` must be positive and the whole format must agree with
  the 4-bit-per-sample rate;
- decoding with the standard 89-entry step-size table and index-adjust table,
  mono blocks as a sequence of 4-byte words and stereo blocks as interleaved
  per-channel words of eight nibbles each;
- bounded behaviour on corrupt input: an invalid step index is refused at
  validation time, a truncated terminal block decodes what is present and
  pads the rest of the block with silence, and no input can panic the
  decoder or produce non-finite samples.

The decoder is checked against an independent Python reference
implementation (`crates/xaudio2/tests/x3daudio_oracle.py`) on generated
mono and stereo vectors, plus deterministic corruption fuzzing.

### X3DAudio spatial math (`x3daudio1_7.dll`)

`crates/xaudio2/src/x3daudio.rs` is the clean-room engine;
`crates/loader/src/services/x3daudio.rs` is the bounded guest boundary for
the two exports:

- `X3DAudioInitialize` validates the speaker channel mask (mono, stereo,
  quad, surround, 5.1, 7.1 and their documented combinations) and the speed
  of sound, and writes the deterministic 20-byte handle. An unsupported mask
  or a non-positive or non-finite speed is `E_INVALIDARG`; a null or
  unwritable handle is `E_POINTER`.
- `X3DAudioCalculate` reads the public `X3DAUDIO_LISTENER`,
  `X3DAUDIO_EMITTER` and `X3DAUDIO_DSP_SETTINGS` structures out of guest
  memory with strict validation and supports the documented flags: matrix
  coefficients, delay times, Doppler, emitter angle and distance, low-pass
  filter direct and reverb coefficients, and reverb level. Volume, LFE, LPF
  and reverb distance curves are interpolated linearly per segment, with
  the documented inverse falloff when no curve is given. Emitter and
  listener cones blend cosine-wise between the inner and outer angle.
  Doppler uses the exact scalar projections on the emitter-to-listener unit
  vector with relativistic clamping below the speed of sound.

Because the public contract of `X3DAudioCalculate` returns nothing, invalid
input — non-normalizable orientations, non-finite positions, non-monotone
curves, inconsistent channel counts, null or unmapped memory — is refused
silently: no guest memory is written and the refusal is counted in the
service diagnostics. Nothing is ever written half-way: every destination is
validated before the first write.

The panning matrix distributes each source channel over the destination
speaker azimuths of the channel mask with cosine interpolation between the
bracketing speakers, normalized energy, and LFE redirection when requested.
The engine is checked against the independent Python oracle for stereo and
5.1 matrices, distance curves, Doppler and refusal cases; the oracle caught
three real defects during development (an inverted speaker sign, the
rear-direction bracketing and a wraparound interpolation defect) which were
fixed in the implementation.

The effects carry their own oracle parity (`crates/xaudio2/tests/dsp_effects.rs`):
the echo impulse taps are compared with the closed-form geometric expectation,
the limiter steady state with the analytic threshold, and the equalizer center
gain with the documented linear amplitude ratio. Deriving the equalizer
expectation from the parameter documentation rather than the filter
realization exposed a real defect — the cookbook coefficients square their
gain constant at the center frequency, so the initial implementation boosted
twice the documented decibels; the constant is now the square root of the
documented gain. Deterministic parameter fuzzing renders finite bounded output
across the documented corners.

### XAPOFX effects (`xapofx1_5.dll!CreateFX`)

`crates/loader/src/services/xaudio2_effects.rs` implements `CreateFX` for:

- `CLSID_FXEQ` — a four-band parametric equalizer (biquads per band with the
  documented frequency, gain and bandwidth ranges);
- `CLSID_FXEcho` — a bounded circular delay line with wet/dry mix and
  feedback, delay in milliseconds inside `[FXECHO_MIN_DELAY,
  FXECHO_MAX_DELAY]`;
- `CLSID_FXMasteringLimiter` — a peak limiter with the documented release
  and loudness parameters, output bounded to the unit range;
- `CLSID_FXReverb` — the existing reverb, now also constructible through
  `CreateFX`;
- the XAudio 2.7 class identifier aliases documented in the public header.

An unknown class identifier is `REGDB_E_CLASSNOTREG`; a null class or output
pointer is `E_POINTER`; malformed initialization data is `E_INVALIDARG`.
`FXECHO_INITDATA` is validated when given; the narrowing of the echo delay
range to the initialized maximum is validated at creation but the runtime
parameter validation keeps the full documented range — this is documented
here as a known simplification.

`IXAudio2Voice::SetEffectParameters` and `GetEffectParameters` accept the
three new parameter structures with exact size validation, and the effect
chain plumbing (`SetEffectChain`, `EnableEffect`, `DisableEffect`) treats
them like the existing effects.

## What is not implemented

- `X3DAUDIO_CALCULATE_REDIRECT_TO_LFE` combines with the matrix but the
  exact Microsoft redistribution curve is approximated by energy-normalized
  panning; the oracle vectors cover the cases the witness exercises.
- Zeros of the listener cone for multi-channel emitters follow the public
  documentation; per-channel emission over `ChannelRadius` beyond the
  documented model is out of scope.
- The effects are time-domain processors without SIMD or GPU offload; they
  are correct first and fast second.

## Verification

- `cargo test --locked -p xenora-xaudio2` — engine, codec and effect unit
  tests, oracle parity and deterministic fuzzing.
- `cargo test --locked -p xenora-loader --test guest_x3daudio_dsp` — the
  PE32+ acceptance witness `fixtures/pe/x3daudio-spatial/entry.c` on the
  x86-64 interpreter, the ARM64 DBT and the scheduled ARM64 DBT with
  timeslice quanta of one and sixty-four instructions: matrix coefficients
  are checked exactly in the guest per scenario (front, hard left with
  Doppler, cone attenuation, multi-segment distance curve), the effect
  chains are round-tripped, the compressed sine is submitted and pumped,
  and the host compares the captured stereo render (left-panned first half,
  right-panned second half, bounded amplitude). Further tests require
  bit-identical audio under both unscheduled engines and across the two
  scheduled quanta. The witness pumps with a dual-mode loop because the two
  execution models differ by design: `GetState` drives the offline render
  contract on the unscheduled paths and is a pure read under the scheduled
  loader, where the pump worker renders while the guest sleeps.

## Evidence class

Class A: synthetic guest PE built from original fixture source, verified
against an independent Python oracle and bit-compared across the two CPU
engines. No Xbox hardware or game content is involved; agreement with Xbox
hardware is not claimed.
