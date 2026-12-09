#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Build a SoundFont voice vector that exercises modulators, the filter and
interpolation.

The script writes into ``tests/vectors``:

- ``voice.sf2``: a 2.01 bank whose instrument zone has a 10 dB resonant
  low-pass at 261 Hz and a CC1-to-vibrato-depth modulator of 100 cents;
- ``voice_open.sf2``: the same bank with the filter open and no modulator;
- ``voice.mid``: a format 0 file that sets CC1 to 127 and plays one note;
- ``voice.txt`` and ``voice_open.txt``: the PCM this script's own parser and
  renderer expect, from the SoundFont 2.01 modulator model, an RBJ two-pole
  low-pass and Catmull-Rom interpolation.

Nothing here imports the Rust code. The renderer follows the design written in
``src/synth.rs``: default modulators, region modulators with the same source and
destination replacing a default, curves, direction and polarity bits,
linear/absolute transforms, four-point interpolation, and the filter units
(absolute cents above 8.176 Hz, resonance in centibels).
"""

import math
import struct
from pathlib import Path

HERE = Path(__file__).resolve().parent
VECTORS = HERE / "vectors"

RATE = 4000
SAMPLE_RATE = 10000
SAMPLE_COUNT = 256
LOOP_START = 0
LOOP_END = 256
FILTER_FC = 6000
FILTER_Q = 100
VIBRATO = 100

DEFAULT_MODULATORS = [
    (0x0502, 48, 960, 0, 0),
    (0x0102, 8, -2400, 0, 0),
    (0x000D, 6, 50, 0, 0),
    (0x0081, 6, 50, 0, 0),
    (0x0587, 48, 960, 0, 0),
    (0x028A, 17, 1000, 0, 0),
    (0x058B, 48, 960, 0, 0),
    (0x00DB, 16, 200, 0, 0),
    (0x00DD, 15, 200, 0, 0),
]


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


def sample_values():
    return [
        int(round(20000 * math.sin(2 * math.pi * 1000 * index / SAMPLE_RATE)))
        for index in range(SAMPLE_COUNT)
    ]


def modulator_record(source, dest, amount, amount_source=0, transform=0):
    return u16(source) + u16(dest) + struct.pack("<h", amount) + u16(amount_source) + u16(transform)


def build_font(filter_fc, filter_q, modulators):
    values = sample_values()
    smpl = b"".join(struct.pack("<h", value) for value in values)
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
    pbag = u16(0) + u16(0) + u16(3) + u16(0)
    pgen = u16(41) + u16(0) + u16(43) + u16(0x7F00) + u16(0) + u16(0)
    inst = name20("voice tone") + u16(0) + name20("EOI") + u16(2)
    igen = (
        u16(43)
        + u16(0x7F00)
        + u16(53)
        + u16(0)
        + u16(54)
        + u16(1)
        + u16(8)
        + u16(filter_fc)
        + u16(9)
        + u16(filter_q)
        + u16(0)
        + u16(0)
    )
    ibag = u16(0) + u16(0) + u16(0) + u16(0)
    imod = b"".join(modulator_record(*row) for row in modulators) + b"\0" * 10
    shdr = (
        name20("voice wave")
        + u32(0)
        + u32(SAMPLE_COUNT)
        + u32(LOOP_START)
        + u32(LOOP_END)
        + u32(SAMPLE_RATE)
        + bytes([60])
        + bytes([0])
        + u16(0)
        + u16(1)
        + b"\0" * 46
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
        + chunk(b"pmod", b"\0" * 10)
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


def build_midi():
    track = (
        b"\0\xb0\x01\x7f"  # CC1 = 127
        + b"\0\xc0\x00"  # program 0
        + b"\0\x90\x3c\x64"  # note on, key 60, velocity 100
        + variable(48)
        + b"\x80\x3c\x40"
        + b"\0\xff\x2f\x00"
    )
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
    sample = shdr[0]
    gens = {}
    for record in igen:
        operand = struct.unpack("<H", record[0:2])[0]
        gens[operand] = struct.unpack("<h", record[2:4])[0]
    first = struct.unpack("<H", ibag[0][0:2])[0]
    mod_first = struct.unpack("<H", ibag[0][2:4])[0]
    mod_last = len(imod)
    region_mods = []
    for record in imod[mod_first:mod_last]:
        region_mods.append(
            {
                "source": struct.unpack("<H", record[0:2])[0],
                "destination": struct.unpack("<H", record[2:4])[0],
                "amount": struct.unpack("<h", record[4:6])[0],
                "amount_source": struct.unpack("<H", record[6:8])[0],
                "transform": struct.unpack("<H", record[8:10])[0],
            }
        )
    mods = [
        {"source": src, "destination": dest, "amount": amount, "amount_source": extra, "transform": transform}
        for src, dest, amount, extra, transform in DEFAULT_MODULATORS
    ]
    for modulator in region_mods:
        for index, old in enumerate(mods):
            if old["source"] == modulator["source"] and old["destination"] == modulator["destination"]:
                mods[index] = modulator
                break
        else:
            mods.append(modulator)
    return {
        "pool": pool,
        "start": struct.unpack("<I", sample[20:24])[0],
        "end": struct.unpack("<I", sample[24:28])[0],
        "loop_start": struct.unpack("<I", sample[28:32])[0],
        "loop_end": struct.unpack("<I", sample[32:36])[0],
        "rate": struct.unpack("<I", sample[36:40])[0],
        "root": sample[40],
        "fdepth": float(gens.get(8, 13500)),
        "fq": float(gens.get(9, 0)),
        "mods": mods,
        "first_gen": first,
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


def source_value(source, voice, cc, pressure):
    index = source & 0x7F
    if source & 0x80:
        raw = cc[voice["channel"]][index] / 127.0
    elif index == 2:
        raw = voice["velocity"] / 127.0
    elif index == 3:
        raw = voice["key"] / 127.0
    elif index in (5, 13):
        raw = pressure[voice["channel"]] / 127.0
    elif index == 6:
        raw = voice["bend"] / 16383.0
    else:
        raw = 0.0
    value = curve(source >> 10, raw)
    if source & 0x100:
        value = 1.0 - value
    if source & 0x200:
        value = 2.0 * value - 1.0
    return value


def contribution(modulator, voice, cc, pressure):
    value = modulator["amount"] * source_value(modulator["source"], voice, cc, pressure)
    if modulator["amount_source"]:
        value *= source_value(modulator["amount_source"], voice, cc, pressure)
    if modulator["transform"] == 2:
        value = abs(value)
    return value


def modulation(destination, voice, cc, pressure):
    return sum(
        contribution(modulator, voice, cc, pressure)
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


def render(font, cc1):
    cc = [[0] * 128 for _ in range(16)]
    for channel in range(16):
        cc[channel][7] = 127
        cc[channel][10] = 64
        cc[channel][11] = 127
    cc[0][1] = cc1
    pressure = [0] * 16
    voice = {
        "channel": 0,
        "key": 60,
        "velocity": 100,
        "bend": 8192,
        "position": float(font["start"]),
        "base_cents": 0.0,
        "vib_phase": 0.0,
        "mods": font["mods"],
        "z1": 0.0,
        "z2": 0.0,
    }
    step = font["rate"] / RATE
    out = []
    cubic = []
    nearest = []
    for frame in range(3000):
        # The region keeps the default attack of -12000 timecents, a linear
        # ramp over 2 ** -10 seconds, and the default release of the same
        # length at the note off on frame 1000.
        level = min(1.0, frame / 3.90625)
        if frame >= 1000:
            level = max(0.0, 1.0 - (frame - 1000) / 3.90625)
        attenuation = modulation(48, voice, cc, pressure)
        cutoff = font["fdepth"] + modulation(8, voice, cc, pressure)
        resonance = font["fq"] + modulation(9, voice, cc, pressure)
        depth = max(0.0, modulation(6, voice, cc, pressure))
        pan = min(max(modulation(17, voice, cc, pressure), -500.0), 500.0)
        cents = voice["base_cents"] + depth * math.sin(voice["vib_phase"])
        step_now = step * 2.0 ** (cents / 1200.0)
        sample = read_sample(font, voice)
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
        nearest.append(nearest_sample(font, voice) * 10.0 ** (-attenuation / 200.0) * math.cos(theta))
        voice["position"] += step_now
        if font["loop_end"] > font["loop_start"] + 1:
            length = font["loop_end"] - font["loop_start"]
            while voice["position"] >= font["loop_end"]:
                voice["position"] -= length
        voice["vib_phase"] += 2.0 * math.pi * 8.176 / RATE
    peak_nearest = max(abs(a - b) * 32767.0 for a, b in zip(cubic, nearest))
    return out[:6000], peak_nearest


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
    closed = build_font(FILTER_FC, FILTER_Q, [(0x0081, 6, VIBRATO, 0, 0)])
    opened = build_font(13500, 0, [])
    (VECTORS / "voice.sf2").write_bytes(closed)
    (VECTORS / "voice_open.sf2").write_bytes(opened)
    (VECTORS / "voice.mid").write_bytes(build_midi())
    pcm, nearest = render(parse_font(closed), 127)
    write_pcm(VECTORS / "voice.txt", pcm, f"nearest_peak {nearest:.3f}")
    pcm_open, _ = render(parse_font(opened), 127)
    write_pcm(VECTORS / "voice_open.txt", pcm_open)
    peak = max(abs(a - b) for a, b in zip(pcm, pcm_open))
    print(
        f"wrote voice.sf2, voice_open.sf2, voice.mid and two PCM files: "
        f"filtered peak {max(abs(v) for v in pcm)}, nearest peak {nearest:.1f}, "
        f"open peak {max(abs(v) for v in pcm_open)}, closed vs open {peak}"
    )


if __name__ == "__main__":
    main()
