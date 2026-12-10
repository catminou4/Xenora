#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Build the SoundFont voice vectors from the SoundFont 2.01 text.

The script writes into ``tests/vectors``:

- ``voice.sf2``: a 2.01 bank with a 10 dB resonant low-pass at 261 Hz and a
  CC1-to-vibrato-depth modulator of 100 cents;
- ``voice_open.sf2``: the same bank with the filter open and no modulator;
- ``voice_env.sf2``: a bank with a constant sample and a delay, attack, hold,
  decay to 120 cB, sustain, and release, with key-number scaling generators;
- ``voice_filter_open.sf2``: the filtered bank with the filter open and the
  same CC1 modulator, so a filter comparison does not also change the pitch;
- ``voice_preset.sf2``: a bank whose preset zone carries a modulator identical
  to the instrument one and a preset attack generator, so section 9.5 and
  section 8.5 addition are visible in the PCM;
- ``voice.mid``, ``voice_env.mid`` and ``voice_preset.mid``: format 0 files
  that play one note and stop at tick 48;
- ``voice.txt``, ``voice_open.txt``, ``voice_env.txt``, ``voice_nearest.txt``,
  ``voice_filter_open.txt`` and ``voice_preset.txt``: the PCM this script's own
  parser and renderer expect.

The renderer is independent of the Rust code. It follows the design written in
``src/synth.rs``: the ten default modulators of sections 8.4.1 to 8.4.10,
region modulators with the same source, destination, amount source and
transform replacing a default, the section 8.2 source curves, the section 9.5
source scales, a six-phase volume envelope (sections 9.1.7 and 8.1.3), an RBJ
two-pole low-pass and four-point Catmull-Rom interpolation.
"""

import math
import struct
from pathlib import Path

HERE = Path(__file__).resolve().parent
VECTORS = HERE / "vectors"

RATE = 4000
FRAMES = 3000
OFF_FRAME = 1000

# Sections 8.4.1 to 8.4.10: source, destination, amount, amount source,
# transform. 8.4.2 prints 0x502 but describes the type-3 switch, 0x0D02.
DEFAULT_MODULATORS = [
    (0x0502, 48, 960, 0, 0),
    (0x0102, 8, -2400, 0x0D02, 0),
    (0x000D, 6, 50, 0, 0),
    (0x0081, 6, 50, 0, 0),
    (0x0587, 48, 960, 0, 0),
    (0x028A, 17, 1000, 0, 0),
    (0x058B, 48, 960, 0, 0),
    (0x00DB, 16, 200, 0, 0),
    (0x00DD, 15, 200, 0, 0),
    (0x020E, 51, 12700, 0x0010, 0),
]

# Section 8.1.3 volume envelope generators for the timed vector.
ENVELOPE_GENERATORS = {
    33: -7973,  # delay 10 ms
    34: -4000,  # attack 99 ms
    35: -4000,  # hold 99 ms
    36: -4000,  # decay 99 ms
    37: 120,  # sustain 12 dB
    38: -2000,  # release 315 ms
    39: 50,  # keynumToVolEnvHold
    40: 50,  # keynumToVolEnvDecay
}


def u16(value):
    return struct.pack("<H", value & 0xFFFF)


def u32(value):
    return struct.pack("<I", value & 0xFFFFFFFF)


def be16(value):
    return struct.pack(">H", value & 0xFFFF)


def be32(value):
    return struct.pack(">I", value & 0xFFFFFFFF)


def name20(text):
    raw = text.encode("ascii")
    return raw + b"\0" * (20 - len(raw))


def chunk(identifier, body):
    if len(body) % 2:
        body += b"\0"
    return identifier + u32(len(body)) + body


def riff_list(form, body):
    return chunk(b"LIST", form + body)


def modulator_record(source, dest, amount, amount_source=0, transform=0):
    return u16(source) + u16(dest) + struct.pack("<h", amount) + u16(amount_source) + u16(transform)


def sine_values():
    return [
        int(round(20000 * math.sin(2 * math.pi * 1000 * index / 10000)))
        for index in range(256)
    ]


def constant_values():
    return [16384] * 64


def build_font(
    values,
    sample_rate,
    loop_mode,
    filter_fc,
    filter_q,
    modulators,
    generators=None,
    preset_generators=None,
    preset_modulators=(),
):
    smpl = b"".join(struct.pack("<h", value) for value in values)
    count = len(values)
    phdr = (
        name20("voice preset")
        + u16(0)
        + u16(0)
        + u16(0)
        + u32(0)
        + u32(0)
        + u32(0)
        + name20("EOP")
        + u16(0)
        + u16(0)
        + u16(1)
        + u32(0)
        + u32(0)
        + u32(0)
    )
    preset_generators = dict(preset_generators or {})
    pgen_parts = [u16(41) + u16(0), u16(43) + u16(0x7F00)]
    for operand, amount in sorted(preset_generators.items()):
        pgen_parts.append(u16(operand) + struct.pack("<h", amount))
    pgen_parts.append(u16(0) + u16(0))
    pgen = b"".join(pgen_parts)
    pmod = b"".join(modulator_record(*row) for row in preset_modulators) + b"\0" * 10
    pbag = u16(0) + u16(0) + u16(len(pgen_parts) - 1) + u16(len(preset_modulators))
    inst = name20("voice tone") + u16(0) + name20("EOI") + u16(2)
    igen_parts = [
        u16(43) + u16(0x7F00),
        u16(53) + u16(0),
        u16(54) + u16(loop_mode),
        u16(8) + u16(filter_fc),
        u16(9) + u16(filter_q),
    ]
    for operand, amount in sorted((generators or {}).items()):
        igen_parts.append(u16(operand) + struct.pack("<h", amount))
    igen_parts.append(u16(0) + u16(0))
    igen = b"".join(igen_parts)
    ibag = u16(0) + u16(0) + u16(0) + u16(0)
    imod = b"".join(modulator_record(*row) for row in modulators) + b"\0" * 10
    shdr = (
        name20("voice wave")
        + u32(0)
        + u32(count)
        + u32(0)
        + u32(count)
        + u32(sample_rate)
        + bytes([60])
        + bytes([0])
        + u16(0)
        + u16(1)
        + name20("EOS")
        + b"\0" * 26
    )
    info = riff_list(
        b"INFO",
        chunk(b"ifil", u16(2) + u16(1))
        + chunk(b"isng", b"EMU8000\0")
        + chunk(b"INAM", b"voice bank\0"),
    )
    sdta = riff_list(b"sdta", chunk(b"smpl", smpl))
    pdta = riff_list(
        b"pdta",
        chunk(b"phdr", phdr)
        + chunk(b"pbag", pbag)
        + chunk(b"pgen", pgen)
        + chunk(b"pmod", pmod)
        + chunk(b"inst", inst)
        + chunk(b"ibag", ibag)
        + chunk(b"igen", igen)
        + chunk(b"imod", imod)
        + chunk(b"shdr", shdr),
    )
    body = b"sfbk" + info + sdta + pdta
    return b"RIFF" + u32(len(body)) + body


def variable(value):
    out = [value & 0x7F]
    value >>= 7
    while value:
        out.append((value & 0x7F) | 0x80)
        value >>= 7
    return bytes(reversed(out))


def build_midi(cc1):
    track = b""
    if cc1 is not None:
        track += b"\0\xb0\x01" + bytes([cc1])
    track += b"\0\xc0\x00"
    track += b"\0\x90\x3c\x64"
    track += variable(48) + b"\x80\x3c\x40"
    track += b"\0\xff\x2f\x00"
    header = b"MThd" + be32(6) + be16(0) + be16(1) + be16(96)
    return header + b"MTrk" + be32(len(track)) + track


def read_chunks(data):
    at = 0
    while at + 8 <= len(data):
        identifier = data[at : at + 4]
        size = struct.unpack("<I", data[at + 4 : at + 8])[0]
        yield identifier, data[at + 8 : at + 8 + size]
        at += 8 + size + (size & 1)


def read_list(data, form):
    for identifier, body in read_chunks(data):
        if identifier == b"LIST" and body[:4] == form:
            return body[4:]
    raise SystemExit(f"missing {form!r} list")


def read_records(list_body, identifier, size):
    for chunk_id, body in read_chunks(list_body):
        if chunk_id == identifier:
            return [body[at : at + size] for at in range(0, len(body) - size + 1, size)]
    raise SystemExit(f"missing {identifier!r} records")


def parse_font(data):
    body = data[12 : 8 + struct.unpack("<I", data[4:8])[0]]
    sdta = read_list(body, b"sdta")
    pdta = read_list(body, b"pdta")
    pool = []
    for identifier, payload in read_chunks(sdta):
        if identifier == b"smpl":
            pool = [float(value) for value in struct.unpack("<%dh" % (len(payload) // 2), payload)]
    shdr = read_records(pdta, b"shdr", 46)
    igen = read_records(pdta, b"igen", 4)
    imod = read_records(pdta, b"imod", 10)
    ibag = read_records(pdta, b"ibag", 4)
    pgen = read_records(pdta, b"pgen", 4)
    pmod = read_records(pdta, b"pmod", 10)
    pbag = read_records(pdta, b"pbag", 4)
    preset_gens = {}
    preset_mods = []
    if len(pbag) >= 2:
        gen_from = struct.unpack("<H", pbag[0][0:2])[0]
        gen_to = struct.unpack("<H", pbag[1][0:2])[0]
        mod_from = struct.unpack("<H", pbag[0][2:4])[0]
        mod_to = struct.unpack("<H", pbag[1][2:4])[0]
        for record in pgen[gen_from:gen_to]:
            operand = struct.unpack("<H", record[0:2])[0]
            preset_gens[operand] = struct.unpack("<h", record[2:4])[0]
        preset_mods = [
            {
                "source": struct.unpack("<H", record[0:2])[0],
                "destination": struct.unpack("<H", record[2:4])[0],
                "amount": struct.unpack("<h", record[4:6])[0],
                "amount_source": struct.unpack("<H", record[6:8])[0],
                "transform": struct.unpack("<H", record[8:10])[0],
            }
            for record in pmod[mod_from:mod_to]
        ]
    sample = shdr[0]
    gens = {}
    for record in igen:
        operand = struct.unpack("<H", record[0:2])[0]
        gens[operand] = struct.unpack("<h", record[2:4])[0]
    mod_first = struct.unpack("<H", ibag[0][2:4])[0]
    region_mods = [
        {
            "source": struct.unpack("<H", record[0:2])[0],
            "destination": struct.unpack("<H", record[2:4])[0],
            "amount": struct.unpack("<h", record[4:6])[0],
            "amount_source": struct.unpack("<H", record[6:8])[0],
            "transform": struct.unpack("<H", record[8:10])[0],
        }
        for record in imod[mod_first:]
    ]
    mods = [
        {
            "source": src,
            "destination": dest,
            "amount": amount,
            "amount_source": extra,
            "transform": transform,
        }
        for src, dest, amount, extra, transform in DEFAULT_MODULATORS
    ]
    for modulator in region_mods:
        for index, old in enumerate(mods):
            if (
                old["source"] == modulator["source"]
                and old["destination"] == modulator["destination"]
                and old["amount_source"] == modulator["amount_source"]
                and old["transform"] == modulator["transform"]
            ):
                mods[index] = modulator
                break
        else:
            mods.append(modulator)
    for modulator in preset_mods:
        for index, old in enumerate(mods):
            if (
                old["source"] == modulator["source"]
                and old["destination"] == modulator["destination"]
                and old["amount_source"] == modulator["amount_source"]
                and old["transform"] == modulator["transform"]
            ):
                old["amount"] = max(-32768, min(32767, old["amount"] + modulator["amount"]))
                break
        else:
            mods.append(modulator)

    def preset_value(operand, default):
        return gens.get(operand, default) + preset_gens.get(operand, 0)

    return {
        "pool": pool,
        "start": struct.unpack("<I", sample[20:24])[0],
        "end": struct.unpack("<I", sample[24:28])[0],
        "loop_start": struct.unpack("<I", sample[28:32])[0],
        "loop_end": struct.unpack("<I", sample[32:36])[0],
        "rate": struct.unpack("<I", sample[36:40])[0],
        "root": sample[40],
        "filter_fc": float(preset_value(8, 13500)),
        "filter_q": float(preset_value(9, 0)),
        "vib_rate": float(preset_value(24, 0)),
        "delay": float(preset_value(33, -12000)),
        "attack": float(preset_value(34, -12000)),
        "hold": float(preset_value(35, -12000)),
        "decay": float(preset_value(36, -12000)),
        "sustain": float(preset_value(37, 0)),
        "release": float(preset_value(38, -12000)),
        "keynum_to_hold": float(preset_value(39, 0)),
        "keynum_to_decay": float(preset_value(40, 0)),
        "mods": mods,
    }


def curve(kind, x):
    kind &= 0x3F
    if kind == 1:
        return 1.0 - (1.0 - x) * (1.0 - x)
    if kind == 2:
        return x * x
    if kind == 3:
        return 1.0 if x >= 0.5 else 0.0
    return x


def source_value(source, voice, cc):
    if (source >> 10) & 0x3F > 3:
        return 0.0
    index = source & 0x7F
    channel = voice["channel"]
    if source & 0x80:
        if index in (0, 6, 32, 38) or 98 <= index <= 101 or 120 <= index <= 127:
            return 0.0
        raw = cc[channel][index] / 128.0
    elif index == 0:
        raw = 1.0
    elif index == 2:
        raw = voice["velocity"] / 127.0
    elif index == 3:
        raw = voice["key"] / 127.0
    elif index == 10:
        raw = 0.0
    elif index == 13:
        raw = voice["pressure"][channel] / 128.0
    elif index == 14:
        raw = voice["bend"] / 16384.0
    elif index == 16:
        raw = voice["sensitivity"][channel] / 128.0
    else:
        raw = 0.0
    value = curve(source >> 10, raw)
    if source & 0x100:
        value = 1.0 - value
    if source & 0x200:
        value = 2.0 * value - 1.0
    return value


def contribution(modulator, voice, cc):
    value = modulator["amount"] * source_value(modulator["source"], voice, cc)
    if modulator["amount_source"]:
        value *= source_value(modulator["amount_source"], voice, cc)
    if modulator["transform"] == 2:
        value = abs(value)
    elif modulator["transform"] != 0:
        value = 0.0
    return value


def modulation(destination, voice, cc):
    return sum(
        contribution(modulator, voice, cc)
        for modulator in voice["mods"]
        if modulator["destination"] == destination
    )


def low_pass(cutoff_hz, resonance_cb, rate):
    if cutoff_hz >= 0.45 * rate:
        return None
    cutoff = min(max(cutoff_hz, 20.0), 0.45 * rate)
    resonance = min(max(resonance_cb, 0.0), 240.0)
    q = min(max(10.0 ** (resonance / 20.0), 0.5), 25.0)
    w0 = 2.0 * math.pi * cutoff / rate
    alpha = math.sin(w0) / (2.0 * q)
    a0 = 1.0 + alpha
    return {
        "b0": ((1.0 - math.cos(w0)) / 2.0) / a0,
        "b1": (1.0 - math.cos(w0)) / a0,
        "b2": ((1.0 - math.cos(w0)) / 2.0) / a0,
        "a1": (-2.0 * math.cos(w0)) / a0,
        "a2": (1.0 - alpha) / a0,
        "gain": 10.0 ** (-resonance / 200.0),
    }


def sample_at(font, voice, index):
    start = font["start"]
    end = font["end"]
    if font["loop_end"] > font["loop_start"] + 1 and (
        index < font["loop_start"] or index >= font["loop_end"]
    ):
        first = font["loop_start"]
        length = font["loop_end"] - font["loop_start"]
        index = first + (index - first) % length
    index = min(max(index, start), end - 1)
    return font["pool"][index] / 32768.0


def read_sample(font, voice):
    position = voice["position"]
    index = math.floor(position)
    if index < font["start"] or index >= font["end"]:
        return None
    fraction = position - index
    p0 = sample_at(font, voice, index - 1)
    p1 = sample_at(font, voice, index)
    p2 = sample_at(font, voice, index + 1)
    p3 = sample_at(font, voice, index + 2)
    t = fraction
    return 0.5 * (
        2.0 * p1
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t * t
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t * t * t
    )


def nearest_sample(font, voice):
    return font["pool"][math.floor(voice["position"])] / 32768.0


def envelope_frames(font, key):
    key_distance = 60.0 - key
    return {
        "delay": 2.0 ** (font["delay"] / 1200.0) * RATE,
        "attack": 2.0 ** (font["attack"] / 1200.0) * RATE,
        "hold": 2.0 ** ((font["hold"] + key_distance * font["keynum_to_hold"]) / 1200.0)
        * RATE,
        "decay": 2.0 ** ((font["decay"] + key_distance * font["keynum_to_decay"]) / 1200.0)
        * RATE,
        "release": 2.0 ** (font["release"] / 1200.0) * RATE,
        "sustain": min(max(font["sustain"], 0.0), 1000.0),
    }


def envelope_level(voice, frame):
    if voice["released"]:
        since = frame - voice["release_start_age"]
        if voice["release_frames"] <= 0.0:
            return 0.0
        centibels = voice["release_start_cb"] + 1000.0 * since / voice["release_frames"]
        if centibels >= 960.0:
            return 0.0
        return 10.0 ** (-centibels / 200.0)
    since = float(frame)
    if since < voice["delay_frames"]:
        return 0.0
    since -= voice["delay_frames"]
    if voice["attack_frames"] > 0.0:
        if since < voice["attack_frames"]:
            return since / voice["attack_frames"]
        since -= voice["attack_frames"]
    if since < voice["hold_frames"]:
        return 1.0
    since -= voice["hold_frames"]
    sustain = voice["sustain_cb"]
    if sustain <= 0.0:
        return 1.0
    if voice["decay_frames"] <= 0.0:
        centibels = sustain
    else:
        centibels = min(1000.0 * since / voice["decay_frames"], sustain)
    if centibels >= 960.0:
        return 0.0
    return 10.0 ** (-centibels / 200.0)


def render(font, cc1, frames=FRAMES, off_frame=OFF_FRAME, nearest_mode=False):
    cc = [[0] * 128 for _ in range(16)]
    for channel in range(16):
        cc[channel][7] = 127
        cc[channel][10] = 64
        cc[channel][11] = 127
    if cc1 is not None:
        cc[0][1] = cc1
    pressure = [0] * 16
    sensitivity = [2] * 16
    envelope = envelope_frames(font, 60)
    voice = {
        "channel": 0,
        "key": 60,
        "velocity": 100,
        "bend": 8192,
        "pressure": pressure,
        "sensitivity": sensitivity,
        "position": float(font["start"]),
        "base_cents": 0.0,
        "vib_phase": 0.0,
        "mods": font["mods"],
        "z1": 0.0,
        "z2": 0.0,
        "delay_frames": envelope["delay"],
        "attack_frames": envelope["attack"],
        "hold_frames": envelope["hold"],
        "decay_frames": envelope["decay"],
        "release_frames": envelope["release"],
        "sustain_cb": envelope["sustain"],
        "released": False,
        "release_start_age": 0,
        "release_start_cb": 0.0,
    }
    out = []
    cubic = []
    nearest = []
    for frame in range(frames):
        if frame == off_frame and not voice["released"]:
            level = envelope_level(voice, frame)
            voice["release_start_cb"] = (
                960.0 if level <= 0.0 else min(max(-200.0 * math.log10(level), 0.0), 960.0)
            )
            voice["release_start_age"] = frame
            voice["released"] = True
        level = envelope_level(voice, frame)
        if voice["released"] and level <= 0.0:
            continue
        attenuation = modulation(48, voice, cc)
        cutoff = font["filter_fc"] + modulation(8, voice, cc)
        resonance = font["filter_q"] + modulation(9, voice, cc)
        depth = max(0.0, modulation(6, voice, cc))
        pan = min(max(modulation(17, voice, cc), -500.0), 500.0)
        cents = (
            voice["base_cents"]
            + modulation(51, voice, cc)
            + depth * math.sin(voice["vib_phase"])
        )
        step_now = (font["rate"] / RATE) * 2.0 ** (cents / 1200.0)
        if nearest_mode:
            sample = nearest_sample(font, voice)
        else:
            sample = read_sample(font, voice)
        if sample is None:
            continue
        value = sample
        section = low_pass(8.176 * 2.0 ** (cutoff / 1200.0), resonance, RATE)
        if section is not None:
            filtered = section["b0"] * value + voice["z1"]
            voice["z1"] = section["b1"] * value - section["a1"] * filtered + voice["z2"]
            voice["z2"] = section["b2"] * value - section["a2"] * filtered
            value = filtered * section["gain"]
        amplitude = value * level * 10.0 ** (-attenuation / 200.0)
        theta = (pan / 500.0 + 1.0) * math.pi / 4.0
        left = amplitude * math.cos(theta)
        right = amplitude * math.sin(theta)
        out.append(int(round(left * 32767.0)))
        out.append(int(round(right * 32767.0)))
        cubic.append(left)
        nearest.append(
            nearest_sample(font, voice) * level * 10.0 ** (-attenuation / 200.0) * math.cos(theta)
        )
        voice["position"] += step_now
        if font["loop_end"] > font["loop_start"] + 1:
            length = font["loop_end"] - font["loop_start"]
            while voice["position"] >= font["loop_end"]:
                voice["position"] -= length
        voice["vib_phase"] += 2.0 * math.pi * (8.176 * 2.0 ** (font["vib_rate"] / 1200.0)) / RATE
    while len(out) < frames * 2:
        out.append(0)
    peak_nearest = max(abs(a - b) * 32767.0 for a, b in zip(cubic, nearest)) if cubic else 0.0
    return out, peak_nearest


def write_pcm(path, pcm, extra=""):
    lines = [
        "# Generated by tests/voice_oracle.py. Do not edit by hand.",
        f"rate {RATE}",
        f"frames {len(pcm) // 2}",
        "channels 2",
        extra,
        "pcm",
        ",".join(str(value) for value in pcm),
    ]
    path.write_text("\n".join(line for line in lines if line) + "\n")


def main():
    VECTORS.mkdir(parents=True, exist_ok=True)
    voice = build_font(sine_values(), 10000, 1, 6000, 100, [(0x0081, 6, 100, 0, 0)])
    opened = build_font(sine_values(), 10000, 1, 13500, 0, [])
    shaped = build_font(
        constant_values(),
        4000,
        1,
        13500,
        0,
        [],
        ENVELOPE_GENERATORS,
    )
    preset = build_font(
        sine_values(),
        10000,
        1,
        13500,
        0,
        [(0x0081, 6, 30, 0, 0)],
        ENVELOPE_GENERATORS,
        preset_generators={34: 1200},
        preset_modulators=[(0x0081, 6, 30, 0, 0)],
    )
    filter_open = build_font(
        sine_values(), 10000, 1, 13500, 0, [(0x0081, 6, 100, 0, 0)]
    )
    (VECTORS / "voice.sf2").write_bytes(voice)
    (VECTORS / "voice_open.sf2").write_bytes(opened)
    (VECTORS / "voice_env.sf2").write_bytes(shaped)
    (VECTORS / "voice_preset.sf2").write_bytes(preset)
    (VECTORS / "voice_filter_open.sf2").write_bytes(filter_open)
    (VECTORS / "voice.mid").write_bytes(build_midi(127))
    (VECTORS / "voice_env.mid").write_bytes(build_midi(None))
    (VECTORS / "voice_preset.mid").write_bytes(build_midi(127))

    pcm, nearest = render(parse_font(voice), 127)
    write_pcm(VECTORS / "voice.txt", pcm, f"nearest_peak {nearest:.3f}")
    pcm_open, _ = render(parse_font(opened), 127)
    write_pcm(VECTORS / "voice_open.txt", pcm_open)
    pcm_env, _ = render(parse_font(shaped), None)
    write_pcm(VECTORS / "voice_env.txt", pcm_env)
    pcm_nearest, _ = render(parse_font(voice), 127, nearest_mode=True)
    write_pcm(VECTORS / "voice_nearest.txt", pcm_nearest)
    pcm_preset, _ = render(parse_font(preset), 127)
    write_pcm(VECTORS / "voice_preset.txt", pcm_preset)
    pcm_filter_open, _ = render(parse_font(filter_open), 127)
    write_pcm(VECTORS / "voice_filter_open.txt", pcm_filter_open)

    trace = {frame: pcm_env[2 * frame] for frame in (20, 240, 640, 860, 950, 1100)}
    print(
        "wrote five banks, three MIDI files and six PCM files: "
        f"filtered peak {max(abs(v) for v in pcm)}, nearest peak {nearest:.1f}, "
        f"open peak {max(abs(v) for v in pcm_open)}, envelope peak {max(abs(v) for v in pcm_env)}, "
        f"preset peak {max(abs(v) for v in pcm_preset)}, trace {trace}"
    )


if __name__ == "__main__":
    main()
