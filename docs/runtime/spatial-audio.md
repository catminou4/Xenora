# Native spatial-audio calculation utilities

`crates/audio-spatial` contains original, host-native spatial coefficient
calculation utilities. They are mathematics utilities only. The crate does
not implement `X3DAudioInitialize`, `X3DAudioCalculate`, a guest-facing X3DAudio
ABI, XAudio2 voice integration, Xbox DSP behavior, licensed spatial-audio
technology or commercial-game compatibility.

## Implemented calculations

- Finite double-precision 3D vector arithmetic with overflow-conscious vector
  length calculation.
- The publicly documented X3DAudio-style left/right-handed coordinate
  conversion rule: negate the Z component of position, velocity and
  orientation vectors when converting between those conventions. The helper
  performs no camera or scene-graph transform.
- Listener and mono-emitter validation. Front/top orientation vectors must be
  finite, normalized and mutually orthogonal within `1e-3`; validation is
  repeated during calculation because pose fields can be mutated cheaply.
- Validated normalized piecewise-linear distance curves with two to sixteen
  strictly increasing points, endpoints at zero and one, and coefficients in
  `0..=1`.
- Publicly documented default distance responses:
  - volume: no attenuation inside one curve-scaler unit, then
    `scaler / distance` amplitude attenuation;
  - direct-path low-pass coefficient: linear from `1.0` at normalized distance
    zero to `0.75` at one;
  - reverb-path low-pass coefficient: constant `0.75`;
  - reverb send level: linear from `1.0` at zero to `0.0` at one.
- Mono point-source horizontal positional panning for explicit stereo,
  5.1-style and 7.1-style layouts. Positional azimuth zero is front and
  positive angles are toward listener right. Panning uses circular pairwise
  constant-power interpolation between adjacent directional speakers;
  low-frequency-effects channels are silent because they are nondirectional.
- Emitter/listener distance, listener-relative azimuth and elevation,
  emitter-front interior angle, projected velocity components and a bounded
  nonrelativistic Doppler frequency multiplier. Velocity magnitudes are
  saturated just below the nominal 343 m/s speed of sound before the ratio is
  clamped to `0.125..=8`, matching the bounded rates accepted by Xenora's
  resampler utility.

The stereo channel order is left, right. The 5.1-style order is front-left,
front-right, center, LFE, surround-left, surround-right with ±30 degree front
speakers and ±120 degree surrounds. The 7.1-style order is front-left,
front-right, center, LFE, side-left, side-right, back-left, back-right with
±30 degree front, ±90 degree side and ±150 degree back speakers. These are
explicit Xenora utility layouts, not a claim about the channel order of any
physical device or proprietary API.

## Public references

- Microsoft Learn, [X3DAudio Overview](https://learn.microsoft.com/en-us/windows/win32/xaudio2/x3daudio-overview):
  listener/emitter concepts, velocity use for Doppler rather than position,
  and Z-negating handedness conversion.
- Microsoft Learn, [`X3DAUDIO_EMITTER`](https://learn.microsoft.com/en-us/windows/win32/api/x3daudio/ns-x3daudio-x3daudio_emitter):
  public default distance-curve shapes and curve-distance scaling semantics.
- Microsoft Learn, [`X3DAUDIO_DSP_SETTINGS`](https://learn.microsoft.com/en-us/windows/win32/api/x3daudio/ns-x3daudio-x3daudio_dsp_settings):
  public meaning and destination-row/source-column ordering of matrix
  coefficients.

These references establish concepts and documented defaults only. Microsoft
does not publish exact proprietary speaker-matrix coefficients or the complete
proprietary implementation, so this crate makes no bit-exact X3DAudio claim.

## Verification

The independent regression suite derives expectations directly from vector
projection, circular constant-power pairwise panning, piecewise-linear
interpolation and the nonrelativistic Doppler equation. It covers handedness
conversion, listener rotation, stereo front/exact-azimuth behavior, 5.1 and
7.1 channel ordering, surround wraparound, power preservation, overhead
elevation, default and custom distance curves, Doppler sign and scaling,
emitter interior angle, malformed orientation/curve/scaler/matrix inputs,
extreme finite velocity and non-finite input rejection.

```sh
cargo test --locked -j 4 -p xenora-audio-spatial
cargo clippy -p xenora-audio-spatial --all-targets -- -D warnings
cargo run --release -p xenora-audio-spatial --example spatial_bench
```

On an Apple M1 Max running macOS 27.2.1, one local release-mode measurement
produced median/P95 cost of 84/125 ns for one mono emitter calculating 7.1
coefficients. This is a synthetic coefficient calculation only, with no mixer,
voice graph, resampler, device output or guest scheduling; it is not a latency
or commercial-game performance claim.

## Remaining limits

Multichannel emitters, channel radii and azimuths, emitter cones, inner radii,
per-channel custom curves, LFE redirection, zero-center behavior, delay-time
calculation, 3D vector-based amplitude panning with elevation, HRTF/binaural
rendering, physical device negotiation and multichannel CoreAudio output are
not implemented. No guest-facing X3DAudio API is registered, and no exact
proprietary X3DAudio behavior, Dolby/DTS technology or commercial-game output
is claimed. Integration with the separately owned XAudio2 runtime and PCM
mixer requires later coordination.
