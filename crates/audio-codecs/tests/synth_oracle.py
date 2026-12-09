#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Build the SoundFont, MIDI and expected-PCM vectors for the synthesiser test.

The script writes nine files into ``tests/vectors``:

- ``synth.sf2``: a 2.01 bank with one preset, one instrument and one looping
  sample, built byte by byte from the SoundFont specification;
- ``synth24.sf2``: the same bank with 24-bit sample data (version 2.04);
- ``synth.mid``: a format 0 Standard MIDI File with a tempo event, a program
  change, one note and an end-of-track event, built from the Standard MIDI File
  1.0 specification;
- ``synth_smpte.mid`` and ``synth_smpte29.mid``: the same events under the SMPTE
  division at 25 and at -29 (30000/1001 drop frame) frames per second;
- ``synth.txt``, ``synth24.txt``, ``synth_smpte.txt`` and ``synth_smpte29.txt``:
  the PCM the documented synthesiser design must produce for each pair,
  computed here from those files with this script's own parsers.

Nothing in this script calls the Rust code. Run it from the crate directory:
``python3 tests/synth_oracle.py``.
"""

import math
import struct
from pathlib import Path

HERE = Path(__file__).resolve().parent
VECTORS = HERE / "vectors"

RATE = 4000
SAMPLE_RATE_OF_BANK = 48000
SAMPLE_COUNT = 128
LOOP_START = 32
LOOP_END = 96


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


def sample_values(with_low_bits):
    """24-bit pool values: a 16-bit sine scaled by 256 plus a low-byte pattern."""
    values = []
    for index in range(SAMPLE_COUNT):
        high = int(round(20000 * math.sin(2 * math.pi * 4 * index / SAMPLE_COUNT)))
        low = (index * 37 + 11) % 256 if with_low_bits else 0
        values.append(high * 256 + low)
    return values


def build_sound_font(with_low_bits, version):
    values = sample_values(with_low_bits)
    smpl = b"".join(struct.pack("<h", value >> 8) for value in values)
    sm24 = bytes(value & 0xFF for value in values)

    phdr = (
        name20("oracle piano")
        + u16(0)  # preset
        + u16(0)  # bank
        + u16(0)  # bag index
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
    pgen = (
        u16(41)
        + u16(0)  # instrument 0
        + u16(43)
        + u16(0x7F00)  # key range 0..127
        + u16(0)
        + u16(0)  # terminator
    )
    pmod = b"\0" * 10
    inst = name20("oracle tone") + u16(0) + name20("EOI") + u16(1)
    ibag = u16(0) + u16(0) + u16(4) + u16(0)
    igen = (
        u16(43)
        + u16(0x7F00)  # key range
        + u16(53)
        + u16(0)  # sample identifier
        + u16(54)
        + u16(1)  # continuous loop
        + u16(0)
        + u16(0)  # terminator
    )
    imod = b"\0" * 10
    shdr = (
        name20("oracle wave")
        + u32(0)  # start
        + u32(SAMPLE_COUNT)  # end
        + u32(LOOP_START)
        + u32(LOOP_END)
        + u32(SAMPLE_RATE_OF_BANK)
        + bytes([60])  # original pitch
        + bytes([0])  # pitch correction
        + u16(0)  # sample link
        + u16(1)  # mono sample
        + b"\0" * 46  # terminator record
    )

    info = riff_list(
        b"INFO",
        chunk(b"ifil", u16(version[0]) + u16(version[1]))
        + chunk(b"isng", b"EMU8000\0")
        + chunk(b"INAM", b"oracle bank\0"),
    )
    sdta_chunks = chunk(b"smpl", smpl)
    if with_low_bits:
        sdta_chunks += chunk(b"sm24", sm24)
    sdta = riff_list(b"sdta", sdta_chunks)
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


def build_midi(division=96, off_tick=48):
    track = (
        b"\0\xff\x51\x03\x07\xa1\x20"  # tempo 500000
        + b"\0\xc0\x00"  # program 0 on channel 0
        + b"\0\x90\x3c\x64"  # note on, key 60, velocity 100
        + variable(off_tick)
        + b"\x80\x3c\x40"  # note off
        + b"\0\xff\x2f\x00"  # end of track
    )
    header = b"MThd" + be32(6) + be16(0) + be16(1) + be16(division)
    return header + b"MTrk" + be32(len(track)) + track


def read_chunks(data):
    at = 0
    while at + 8 <= len(data):
        identifier = data[at : at + 4]
        size = struct.unpack("<I", data[at + 4 : at + 8])[0]
        body = data[at + 8 : at + 8 + size]
        yield identifier, body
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


def parse_sound_font(data):
    assert data[:4] == b"RIFF" and data[8:12] == b"sfbk", "not a SoundFont"
    total = struct.unpack("<I", data[4:8])[0]
    body = data[12 : 8 + total]
    info = read_list(body, b"INFO")
    version = (2, 1)
    for identifier, payload in read_chunks(info):
        if identifier == b"ifil" and len(payload) >= 4:
            version = struct.unpack("<HH", payload[:4])
    sdta = read_list(body, b"sdta")
    pdta = read_list(body, b"pdta")
    smpl = None
    sm24 = None
    for identifier, payload in read_chunks(sdta):
        if identifier == b"smpl":
            smpl = list(struct.unpack("<%dh" % (len(payload) // 2), payload))
        elif identifier == b"sm24":
            sm24 = list(payload)
    assert smpl is not None, "missing smpl"
    samples = len(smpl)
    # The 2.04 specification ignores sm24 below version 2.04 and when its size
    # is not one byte per sample, plus one byte for an odd sample count.
    matched = sm24 is not None and version >= (2, 4) and (
        len(sm24) == samples or (samples % 2 == 1 and len(sm24) == samples + 1)
    )
    pool = (
        [float(high) + low / 256.0 for high, low in zip(smpl, sm24)]
        if matched
        else [float(value) for value in smpl]
    )
    shdr = read_records(pdta, b"shdr", 46)
    samples = []
    for record in shdr[:-1]:
        samples.append(
            {
                "start": struct.unpack("<I", record[20:24])[0],
                "end": struct.unpack("<I", record[24:28])[0],
                "loop_start": struct.unpack("<I", record[28:32])[0],
                "loop_end": struct.unpack("<I", record[32:36])[0],
                "rate": struct.unpack("<I", record[36:40])[0],
                "root": record[40],
                "correction": struct.unpack("<b", record[41:42])[0],
            }
        )
    phdr = read_records(pdta, b"phdr", 38)
    pbag = read_records(pdta, b"pbag", 4)
    pgen = read_records(pdta, b"pgen", 4)
    inst = read_records(pdta, b"inst", 22)
    ibag = read_records(pdta, b"ibag", 4)
    igen = read_records(pdta, b"igen", 4)

    def gens(records, first, last):
        out = {}
        for record in records[first:last]:
            operand = struct.unpack("<H", record[0:2])[0]
            amount = struct.unpack("<h", record[2:4])[0]
            out[operand] = amount
        return out

    def ranges(values, operand):
        if operand not in values:
            return (0, 127)
        amount = values[operand] & 0xFFFF
        return (amount & 0xFF, amount >> 8)

    presets = []
    for index in range(len(phdr) - 1):
        record = phdr[index]
        bank = struct.unpack("<H", record[22:24])[0]
        program = struct.unpack("<H", record[20:22])[0]
        first = struct.unpack("<H", record[24:26])[0]
        last = struct.unpack("<H", phdr[index + 1][24:26])[0]
        regions = []
        for zone in range(first, last):
            gen_first = struct.unpack("<H", pbag[zone][0:2])[0]
            gen_last = struct.unpack("<H", pbag[zone + 1][0:2])[0]
            preset_gens = gens(pgen, gen_first, gen_last)
            instrument = preset_gens.get(41)
            if instrument is None:
                continue
            bag_first = struct.unpack("<H", inst[instrument][20:22])[0]
            bag_last = struct.unpack("<H", inst[instrument + 1][20:22])[0]
            for zone_index in range(bag_first, bag_last):
                gen_first = struct.unpack("<H", ibag[zone_index][0:2])[0]
                gen_last = struct.unpack("<H", ibag[zone_index + 1][0:2])[0]
                values = gens(igen, gen_first, gen_last)
                sample_index = values.get(53)
                if sample_index is None:
                    continue
                sample = samples[sample_index]
                key_range = ranges(values, 43)
                vel_range = ranges(values, 44)
                regions.append(
                    {
                        "key_low": key_range[0],
                        "key_high": key_range[1],
                        "vel_low": vel_range[0],
                        "vel_high": vel_range[1],
                        "sample": sample,
                        "loop_mode": values.get(54, 0),
                        "root": sample["root"],
                        "tune": values.get(51, 0) * 100.0 + values.get(52, 0) + sample["correction"],
                        "scale": float(values.get(56, 100)),
                        "attenuation": float(values.get(48, 0) + preset_gens.get(48, 0)),
                        "pan": float(values.get(15, 0) + preset_gens.get(15, 0)),
                        "delay": float(values.get(33, -12000) + preset_gens.get(33, 0)),
                        "attack": float(values.get(34, -12000) + preset_gens.get(34, 0)),
                        "hold": float(values.get(35, -12000) + preset_gens.get(35, 0)),
                        "decay": float(values.get(36, -12000) + preset_gens.get(36, 0)),
                        "sustain": float(values.get(37, 0) + preset_gens.get(37, 0)),
                        "release": float(values.get(38, -12000) + preset_gens.get(38, 0)),
                        "keynum_to_hold": float(values.get(39, 0) + preset_gens.get(39, 0)),
                        "keynum_to_decay": float(values.get(40, 0) + preset_gens.get(40, 0)),
                    }
                )
        if regions:
            presets.append({"bank": bank, "program": program, "regions": regions})
    return {"presets": presets, "samples": samples, "pool": pool}


def read_variable(data, at):
    value = 0
    while True:
        byte = data[at]
        at += 1
        value = (value << 7) | (byte & 0x7F)
        if not byte & 0x80:
            return value, at


def parse_midi(data):
    assert data[:4] == b"MThd", "missing MThd"
    header_length = struct.unpack(">I", data[4:8])[0]
    raw_division = struct.unpack(">H", data[12:14])[0]
    if raw_division & 0x8000:
        # The high byte is the negative SMPTE format; 0xE7 is -25.
        division = ("smpte", (-(raw_division >> 8)) & 0xFF, raw_division & 0xFF)
    else:
        division = ("metrical", raw_division)
    at = 8 + header_length
    events = []
    while at + 8 <= len(data):
        identifier = data[at : at + 4]
        size = struct.unpack(">I", data[at + 4 : at + 8])[0]
        body = data[at + 8 : at + 8 + size]
        at += 8 + size
        if identifier != b"MTrk":
            continue
        cursor = 0
        tick = 0
        running = None
        while cursor < len(body):
            delta, cursor = read_variable(body, cursor)
            tick += delta
            status = body[cursor]
            if status & 0x80:
                cursor += 1
                if status < 0xF0:
                    running = status
            else:
                status = running
            if status == 0xFF:
                meta = body[cursor]
                cursor += 1
                length, cursor = read_variable(body, cursor)
                payload = body[cursor : cursor + length]
                cursor += length
                events.append((tick, "meta", meta, payload, 0))
            elif status in (0xF0, 0xF7):
                length, cursor = read_variable(body, cursor)
                cursor += length
            else:
                high = status & 0xF0
                first = body[cursor] & 0x7F
                cursor += 1
                if high in (0xC0, 0xD0):
                    events.append((tick, "program" if high == 0xC0 else "pressure", status & 0x0F, first, 0))
                else:
                    second = body[cursor] & 0x7F
                    cursor += 1
                    events.append((tick, high, status & 0x0F, first, second))
    return {"division": division, "events": events}


def tempo_map(events):
    changes = [(0, 500000)]
    for tick, kind, first, second, _third in events:
        if kind == "meta" and first == 0x51 and len(second) == 3:
            changes.append((tick, (second[0] << 16) | (second[1] << 8) | second[2]))
    changes.sort()
    deduped = []
    for tick, tempo in changes:
        if deduped and deduped[-1][0] == tick:
            deduped[-1] = (tick, tempo)
        else:
            deduped.append((tick, tempo))
    return deduped


def samples_at(division, tempo, tick, rate):
    if division[0] == "smpte":
        # SMPTE timing ignores the tempo map; -29 is the 30000/1001 drop-frame
        # rate and the other allowed rates are whole frames per second.
        frames = 30000.0 / 1001.0 if division[1] == 29 else float(division[1])
        return int(math.floor(tick / (division[2] * frames) * rate + 0.5))
    ticks_per_quarter = division[1]
    seconds = 0.0
    done = 0
    current = 500000
    for change_tick, change_tempo in tempo:
        if change_tick >= tick:
            break
        if change_tick > done:
            seconds += (change_tick - done) * current / 1e6 / ticks_per_quarter
            done = change_tick
        current = change_tempo
    if tick > done:
        seconds += (tick - done) * current / 1e6 / ticks_per_quarter
    return int(math.floor(seconds * rate + 0.5))


def seconds_of(timecents):
    return 2.0 ** (timecents / 1200.0)


def centibels_to_gain(centibels):
    return 10.0 ** (-centibels / 200.0)


def level(voice):
    """Sections 9.1.7, 36 and 38: the volume envelope in six phases."""
    if voice["released"]:
        since = float(voice["age"] - voice["release_start_age"])
        if voice["release"] <= 0.0:
            return 0.0
        centibels = voice["release_start_cb"] + 1000.0 * since / voice["release"]
        if centibels >= 960.0:
            return 0.0
        return 10.0 ** (-centibels / 200.0)
    since = float(voice["age"])
    if since < voice["delay"]:
        return 0.0
    since -= voice["delay"]
    if voice["attack"] > 0.0:
        if since < voice["attack"]:
            return since / voice["attack"]
        since -= voice["attack"]
    if since < voice["hold"]:
        return 1.0
    since -= voice["hold"]
    sustain = voice["sustain_cb"]
    if sustain <= 0.0:
        return 1.0
    if voice["decay"] <= 0.0:
        centibels = sustain
    else:
        centibels = min(1000.0 * since / voice["decay"], sustain)
    if centibels >= 960.0:
        return 0.0
    return 10.0 ** (-centibels / 200.0)


def render(sound_font, midi, rate):
    division = midi["division"]
    tempo = tempo_map(midi["events"])
    voices = []
    banks = [0] * 16
    programs = [0] * 16
    bend = [8192] * 16
    out = []
    pool = sound_font["pool"]

    def start(key, velocity, channel):
        bank = 128 if channel == 9 else banks[channel]
        program = programs[channel]
        preset = next(
            (item for item in sound_font["presets"] if item["bank"] == bank and item["program"] == program),
            None,
        )
        if preset is None:
            return
        for region in preset["regions"]:
            if not region["key_low"] <= key <= region["key_high"]:
                continue
            if not region["vel_low"] <= velocity <= region["vel_high"]:
                continue
            cents = (key - region["root"]) * region["scale"] + region["tune"]
            step = (region["sample"]["rate"] / rate) * 2.0 ** (cents / 1200.0)
            # CC10 is 64, which is the centre: its bipolar default modulator
            # contributes 2 * (64 / 128) - 1 = 0.
            pan = max(-1.0, min(1.0, region["pan"] / 500.0))
            theta = (pan + 1.0) * math.pi / 4.0
            key_distance = 60.0 - key
            voices.append(
                {
                    "region": region,
                    "channel": channel,
                    "key": key,
                    "position": float(region["sample"]["start"]),
                    "step": step,
                    "age": 0,
                    "released": False,
                    "release_start_age": 0,
                    "release_start_cb": 0.0,
                    "delay": seconds_of(region["delay"]) * rate,
                    "attack": seconds_of(region["attack"]) * rate,
                    "hold": 2.0
                    ** (
                        (region["hold"] + key_distance * region["keynum_to_hold"])
                        / 1200.0
                    )
                    * rate,
                    "decay": 2.0
                    ** (
                        (region["decay"] + key_distance * region["keynum_to_decay"])
                        / 1200.0
                    )
                    * rate,
                    "release": seconds_of(region["release"]) * rate,
                    "sustain_cb": min(max(region["sustain"], 0.0), 1000.0),
                    # Velocity to attenuation (8.4.1) and CC7/CC11 at their
                    # default 127, which leave 960 * (1 / 128) ** 2 cB each.
                    "gain": centibels_to_gain(
                        region["attenuation"]
                        + 960.0 * (1.0 - velocity / 127.0) ** 2
                        + 2.0 * 960.0 * (1.0 / 128.0) ** 2
                    ),
                    "left": math.cos(theta),
                    "right": math.sin(theta),
                }
            )

    def release(key, channel):
        for voice in voices:
            if voice["channel"] == channel and voice["key"] == key and not voice["released"]:
                current = level(voice)
                voice["release_start_cb"] = (
                    960.0
                    if current <= 0.0
                    else min(max(-200.0 * math.log10(current), 0.0), 960.0)
                )
                voice["release_start_age"] = voice["age"]
                voice["released"] = True

    def to_i16(value):
        scaled = max(-1.0, min(1.0, value)) * 32767.0
        return int(math.floor(scaled + 0.5)) if scaled >= 0 else int(math.ceil(scaled - 0.5))

    def render_frames(frames):
        nonlocal voices
        for _ in range(frames):
            left = 0.0
            right = 0.0
            kept = []
            for voice in voices:
                current = level(voice)
                if voice["released"] and current <= 0.0:
                    continue
                region = voice["region"]
                sample = region["sample"]
                index = math.floor(voice["position"])
                if index < sample["start"] or index >= sample["end"]:
                    continue
                value = pool[index] / 32768.0
                voice["position"] += voice["step"]
                looping = region["loop_mode"] == 1 or (region["loop_mode"] == 3 and not voice["released"])
                if looping and sample["loop_end"] > sample["loop_start"] + 1:
                    length = float(sample["loop_end"] - sample["loop_start"])
                    while voice["position"] >= sample["loop_end"]:
                        voice["position"] -= length
                voice["age"] += 1
                amplitude = value * voice["gain"] * current
                left += amplitude * voice["left"]
                right += amplitude * voice["right"]
                kept.append(voice)
            voices = kept
            out.append(to_i16(left))
            out.append(to_i16(right))

    now = 0
    for tick, kind, first, second, third in sorted(midi["events"], key=lambda event: event[0]):
        at = samples_at(division, tempo, tick, rate)
        if at > now:
            render_frames(at - now)
            now = at
        if kind == 0x90 and third:
            start(second, third, first)
        elif kind == 0x80 or (kind == 0x90 and not third):
            release(second, first)
        elif kind == "program":
            programs[first] = second & 0x7F
    render_frames(rate // 2)
    return out


def write_pcm(path, pcm):
    peak = max(abs(value) for value in pcm)
    rms = math.sqrt(sum(value * value for value in pcm) / len(pcm))
    lines = [
        "# Generated by tests/synth_oracle.py. Do not edit by hand.",
        f"rate {RATE}",
        f"frames {len(pcm) // 2}",
        f"channels 2",
        f"peak {peak}",
        f"rms {rms:.3f}",
        "pcm",
        ",".join(str(value) for value in pcm),
    ]
    path.write_text("\n".join(lines) + "\n")
    return peak, rms


def main():
    VECTORS.mkdir(parents=True, exist_ok=True)
    sound_font = build_sound_font(False, (2, 1))
    sound_font_24 = build_sound_font(True, (2, 4))
    midi = build_midi(96)
    smpte = build_midi(0xE728)  # -25 frames per second, 40 ticks per frame
    smpte29 = build_midi(0xE319, off_tick=750)  # -29 frames per second, 25 ticks per frame
    (VECTORS / "synth.sf2").write_bytes(sound_font)
    (VECTORS / "synth24.sf2").write_bytes(sound_font_24)
    (VECTORS / "synth.mid").write_bytes(midi)
    (VECTORS / "synth_smpte.mid").write_bytes(smpte)
    (VECTORS / "synth_smpte29.mid").write_bytes(smpte29)
    parsed_midi = parse_midi(midi)
    pcm = render(parse_sound_font(sound_font), parsed_midi, RATE)
    peak, rms = write_pcm(VECTORS / "synth.txt", pcm)
    pcm_24 = render(parse_sound_font(sound_font_24), parsed_midi, RATE)
    peak_24, rms_24 = write_pcm(VECTORS / "synth24.txt", pcm_24)
    pcm_smpte = render(parse_sound_font(sound_font), parse_midi(smpte), RATE)
    peak_s, rms_s = write_pcm(VECTORS / "synth_smpte.txt", pcm_smpte)
    pcm_smpte29 = render(parse_sound_font(sound_font), parse_midi(smpte29), RATE)
    peak_s29, rms_s29 = write_pcm(VECTORS / "synth_smpte29.txt", pcm_smpte29)
    differing = sum(1 for a, b in zip(pcm, pcm_24) if a != b)
    print(
        f"wrote synth.sf2, synth24.sf2, synth.mid, synth_smpte.mid, synth_smpte29.mid and four PCM files: "
        f"16-bit peak {peak}, rms {rms:.1f}; 24-bit peak {peak_24}, rms {rms_24:.1f}; "
        f"SMPTE peak {peak_s}, rms {rms_s:.1f}; SMPTE -29 peak {peak_s29}, rms {rms_s29:.1f}; "
        f"{differing} samples differ"
    )


if __name__ == "__main__":
    main()
