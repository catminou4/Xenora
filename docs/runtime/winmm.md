# Windows Multimedia (`winmm.dll`)

This page describes the `winmm.dll` service: MIDI output, the mixer, the Media
Control Interface (MCI) command strings and `PlaySound`. The implementation is
original safe Rust in `crates/loader/src/services/winmm/`, written from the
public `mmeapi.h` and `mciapi.h` contracts, the MIDI 1.0 wire format and the
Standard MIDI File 1.0 tempo map. It has not been compared with a Windows
machine, so every statement below describes this service, not Windows.

## Output device queue

Every sound this service renders goes to one process-wide queue of 48 kHz
stereo `f32` frames, the rate of the mixer output in `xenora-audio`. The host
reads it with `ServicesState::drain_winmm_pcm(frames)`. The queue holds ten
seconds; a sound that does not fit is refused instead of dropping older audio.
The mixer volume and mute switch scale each frame as it enters the queue, so a
change applies to sounds queued after it.

## MIDI output

One port-class device, `MOD_MIDIPORT`, zero voices and a channel mask of
`0xFFFF`. `midiOutShortMsg` parses the documented packed message: the status
byte in the low byte, then the first and second data bytes. The service keeps
the notes, programs, pitch-wheel values and volumes of each open stream, so a
zero-velocity note on releases a key, controller 120 and 123 release every note
of a channel, and a repeated note on does not start a key twice. The notes are
readable through `ServicesState::winmm_midi_notes()`.

`midiOutLongMsg` accepts one complete system-exclusive message (`F0` … `F7`)
from a `MIDIHDR` and records its payload. The header follows the Win64 layout:
120 bytes, `dwFlags` at offset 24, with the documented prepared, in-queue and
done transitions. A callback is refused with `MMSYSERR_NOTSUPPORTED`; this
service has no guest notification to run.

No MIDI hardware and no sound bank exist. A message never leaves the process
and a note never sounds.

## Mixer

One mixer device with one destination line, `Speakers`, one source line,
`Wave out`, and two controls per line: a volume fader with the documented
`0..=65535` range and a mute switch. `mixerGetDevCaps`, `mixerGetLineInfo`,
`mixerGetLineControls`, `mixerGetControlDetails` and
`mixerSetControlDetails` use the Win64 structures. The wide forms hold UTF-16
names: `MIXERCAPS` 80 bytes, `MIXERLINE` 288 and `MIXERCONTROL` 228. The
narrow forms hold the same fields with 8-bit names: 48, 176 and 148 bytes.
`MIXERLINECONTROLS` and `MIXERCONTROLDETAILS` are 32 bytes in both forms
because their pointers are 8 bytes wide on this platform.

A control the device does not have is refused with `MIXERR_INVALCONTROL`, a
line it does not have with `MIXERR_INVALLINE`, and a value outside the
documented range with `MIXERR_INVALVALUE`.

## Media Control Interface

`mciSendStringA/W` reads the documented verb, device and argument grammar. The
device types are:

- `waveaudio`: the file is decoded through `xenora-audio-codecs` to the device
  rate and queued. `status length` reports whole milliseconds; a play command
  without `to` renders the whole decoded sound, so the rounded length never
  shortens it.
- `sequencer`: the file is parsed as a Standard MIDI File and `status length`
  comes from its tempo map, or from its SMPTE division, which ignores the tempo
  map. No bank is loaded, so `play` queues no samples.

The commands are `open`, `close`, `play`, `stop`, `pause`, `resume`, `seek`,
`set`, `status` and `info`. `play` accepts `from`, `to`, `notify` and `wait`;
`seek` accepts `to`, `start` and `end`. A reply the device does not have is
refused with the documented `MCIERR_*` code instead of being invented, and a
reply that does not fit the caller's buffer reports `MCIERR_PARAM_OVERFLOW`.
`mciGetDeviceID` answers `0` for a name that is not open. A callback is
accepted syntactically and never posted, because this service has no message
transport of its own.

The device has no clock that advances while the guest does nothing, so
`status position` is the end of the sound after a play and `status mode` stays
`MCI_MODE_PLAY` until the guest stops or closes the device.

## `PlaySound` and `sndPlaySound`

`PlaySoundW/A` and `sndPlaySoundW/A` play a RIFF/WAVE image from guest memory
(`SND_MEMORY`), a file on the synthetic drive (`SND_FILENAME`) or a `WAVE`
resource of a guest image (`SND_RESOURCE` with its module handle). The resource
is resolved by the same `ResourceRuntime` that serves `FindResource`, which the
standard service startup now registers for every process. A null module handle
names the main image. `SND_ASYNC`, `SND_LOOP`, `SND_NOSTOP` and `SND_PURGE`
follow the documented rules: a loop needs an asynchronous request,
`SND_NOSTOP` refuses a sound while the device is busy, and `SND_PURGE` drops the
queued sound. A missing identifier, a handle that names no admitted image and a
payload that is not a wave file all return `FALSE`. A system alias is refused
because no system sound set exists.

## Verification

`crates/loader/tests/winmm_oracle.py` builds the wave images, the expected
sample levels, the Standard MIDI File and the MIDI note states from the public
RIFF, WAVEFORMATEX, ITU-T G.711, MIDI 1.0 and Standard MIDI File rules. It does
not import the Rust code. `crates/loader/tests/runtime_winmm.rs` imports
`winmm.dll` into a guest PE and checks ten cases through the guest dispatch
path: three wave encodings, file playback and purge, refusals, `waveaudio`
playback and error codes, the parser errors, the sequencer length, the MIDI
wire format, the mixer gain and mute, and a `WAVE` resource played through
`SND_RESOURCE` by identifier and module handle.

## Limits

- No MIDI hardware, sound bank, synthesis or loopback exists.
- No mixer line other than the one speaker destination and one wave-out
  source exists.
- A `sequencer` device never renders audio; only its length is modelled.
- No notification callback is posted for MIDI, MCI or mixer objects.
- MCI models milliseconds only; other time formats are refused.
- `PlaySound` cannot play a system alias; no system sound set exists.
- No Windows execution comparison was made, and this is not a statement of
  compatibility with a specific Windows version.
