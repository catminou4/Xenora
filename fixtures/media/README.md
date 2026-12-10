# Original synthetic media fixtures

`echo-h264-16x16-6f.mov` is generated locally by
`generate_echo_avsync.swift` with AVAssetWriter. It contains six original
16×16 H.264 frames at exact 1/30 second presentation timestamps, with frame
reordering disabled. No external or proprietary media is used.

`echo-pcm-48k-stereo.wav` is generated deterministically by
`generate_echo_pcm.py`: 9,600 stereo PCM16 frames at 48 kHz, exactly
0.2 seconds. The left and right channels are distinct low-amplitude 250 Hz
and 280 Hz sine waves. The matching video duration is also 0.2 seconds.

`echo-h264-aac.mp4`, `echo-h264-pcm.mov` and `echo-h264-reordered.mp4` are
generated with native ARM64 Swift and AVAssetWriter by
`generate_echo_h264_aac.swift`. The first two contain six distinct 32×32
H.264 frames at 30 Hz and 9,600 samples at 48 kHz per channel. The AAC MP4
contains stereo 480 Hz and 960 Hz sine waves and the PCM MOV contains a
mono 480 Hz sine wave, each with amplitude 8000. The reordered MP4 contains
24 128×128 H.264 frames with genuine compressed presentation reordering
and 38,400 stereo AAC audio samples per channel. Colors cycle through the
six generator-defined two-region patterns. The generator verifies that the
compressed output PTS order descends at least once for the reordered variant
and stays strictly ordered for the others.

On Apple Silicon, regenerate from this directory using:

```sh
swiftc generate_echo_avsync.swift -o /tmp/generate_echo_avsync
/tmp/generate_echo_avsync echo-h264-16x16-6f.mov
python3 generate_echo_pcm.py echo-pcm-48k-stereo.wav
swiftc -target arm64-apple-macos14.0 generate_echo_h264_aac.swift -o /tmp/generate_echo_h264_aac
/tmp/generate_echo_h264_aac echo-h264-aac.mp4 aac
/tmp/generate_echo_h264_aac echo-h264-pcm.mov pcm
/tmp/generate_echo_h264_aac echo-h264-reordered.mp4 reordered
```

VideoToolbox and AAC encoder output may vary by operating system or hardware.
The reproducibility contract is the decoded shape, timestamps, arithmetic
signal expectations and presence of presentation reordering, rather than
byte-identical compressed files. Independent native AVAssetReader inspection
on December 5, 2026 measured a maximum center-pixel channel difference of
13 in each H.264 fixture and zero difference over all 9,600 mono PCM samples.
The Rust tests compare H.264 pixels within a documented tolerance of 16 and
AAC frequency and amplitude within bounded tolerances.

These are synthetic, unprotected test inputs. They provide no evidence about
commercial media, protected content or Xbox formats.
