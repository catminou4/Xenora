# Bounded RIFF/WAVE audio file utilities

`xenora-audio-wave` is an original host-side utility crate for canonical
little-endian RIFF/WAVE byte streams. It supports uncompressed PCM8, PCM16,
packed PCM24, PCM32 and IEEE float32 data and exposes normalized finite
interleaved `f32` samples. The crate is safe Rust, has no external dependencies
and forbids unsafe code.

This is file tooling for independently generated fixtures, captures and
developer diagnostics. It is not an XAudio2 WAVEFORMAT guest ABI, not a mixer
integration, not a compressed streaming decoder and not an Xbox compatibility
claim. ADPCM, XMA, XMA2, WMA, big-endian RIFX and other compressed codecs are
explicitly unsupported.

## Public format references

- Microsoft Learn, `WAVEFORMATEX`, for the base wave-format fields:
  <https://learn.microsoft.com/en-us/windows/win32/api/mmreg/ns-mmreg-waveformatex>
- Microsoft Learn, `WAVEFORMATEXTENSIBLE`, for extension size, valid bits,
  channel mask and subformat layout:
  <https://learn.microsoft.com/en-us/windows/win32/api/mmreg/ns-mmreg-waveformatextensible>
- Microsoft Learn, Waveform Audio File Format, for public RIFF/WAVE chunk
  structure:
  <https://learn.microsoft.com/en-us/windows/win32/multimedia/waveform-audio-file-format>

No leaked SDK material, proprietary codec implementation or commercial game
audio asset is used.

## Parsing rules

`decode_interleaved` deliberately accepts a strict canonical subset:

- the input is at most 64 MiB;
- the declared RIFF size exactly matches the input length;
- chunks are size-prefixed, in bounds and padded to even byte positions;
- one `fmt ` chunk appears before exactly one `data` chunk;
- unknown well-formed chunks are ignored;
- channels are bounded to one through eight;
- sample rates are bounded to 8,000 through 384,000 Hz;
- at most 8,388,608 interleaved samples are decoded;
- block alignment and average byte rate must exactly match the format;
- the data size must contain a whole number of frames.

PCM integer samples use the negative full-scale magnitude as the normalization
divisor. Positive full scale therefore approaches but does not exactly reach
`+1.0`; negative full scale is exactly `-1.0`. Float data must be finite.

WAVEFORMATEXTENSIBLE is accepted for PCM and IEEE-float subtypes. Its extension
must contain the documented 22-byte extension fields. Valid bits must equal
the container width in this initial subset; 24-bit audio packed in a 32-bit
container is explicitly unsupported. A nonzero channel mask must have exactly
the same number of set bits as the channel count and is preserved in metadata.

## Encoding rules

`encode_interleaved` writes a canonical 16-byte base format chunk followed by
one data chunk. It supports PCM8, PCM16, packed PCM24, PCM32 and float32
output. Input must be finite and a whole number of interleaved frames. Integer
conversion clamps to `-1.0..=1.0`, rounds to nearest, scales negative full
scale to the exact negative integer code and positive full scale to the
maximum positive code. No dithering is applied. Odd-sized PCM8 data receives
the required zero padding byte.

The encoding API allocates one bounded output byte vector. It is intended for
offline capture after recording finishes, not for allocation on a real-time
audio render thread.

## Regression coverage

`crates/audio-wave/tests/wave.rs` constructs exact byte layouts and integer
mappings independently of the encoder. It covers canonical PCM16 header bytes,
PCM8/PCM16/PCM24/PCM32/float decoding, WAVEFORMATEXTENSIBLE masks, unknown
odd-sized chunks, malformed chunk padding and ordering, duplicate data,
invalid rates/channel counts/block alignment/byte rates, unsupported compressed
formats, unsupported valid-bit containers, malformed masks, non-finite float
data and encode/decode round trips.

## Executed verification

On Apple M1 Max, macOS 27.2.1, native arm64:

- `cargo test --locked -j 4 -p xenora-audio-wave`: 11 passed, 0 failed.
- `cargo clippy -p xenora-audio-wave --all-targets -- -D warnings`: passed.
- `cargo run --release -p xenora-audio-wave --example wave_bench`: completed.

One synthetic release-mode measurement for a one-second stereo 48 kHz PCM16
buffer (48,000 frames) reported approximately 154.7 µs median / 205.4 µs P95
to encode and 156.5 µs median / 205.4 µs P95 to decode on the local machine.
This is offline file-processing cost only and is not a real-time audio latency
or game-performance claim.

## Remaining limitations

- No streaming incremental reader or writer exists yet.
- No filesystem or capture integration exists; callers provide or consume byte
  slices.
- No compressed codec, loop metadata, cue metadata, broadcast-wave metadata or
  big-endian RIFX support exists.
- Valid bits narrower than the integer container are not yet decoded.
- Channel-mask semantic positions are preserved but not interpreted.
- WAVEFORMATEXTENSIBLE output is not emitted; the encoder writes canonical base
  format chunks.
