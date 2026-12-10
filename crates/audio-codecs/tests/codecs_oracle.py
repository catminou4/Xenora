#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent reference values for the `xenora-audio-codecs` Rust tests.

This script does not run the Rust code. It re-derives every expectation from
the published tables and formulas:

* ITU-T Recommendation G.711 (1988) segment tables, bias and bit order.
* Microsoft "Multimedia Data Standards Update" (April 1994), ADPCM block
  headers, nibble order and adaptation tables.
* WAVE_FORMATEX linear PCM scaling.
* The Kaiser-windowed polyphase resampler contract documented in
  `src/resample.rs`, evaluated at exact fractional positions instead of from
  the Rust phase table.

Modes:

    g711       decoder table for all 256 codes, then every 16-bit input code
    pcm        encode and decode vectors for the five linear encodings
    adpcm      IMA and Microsoft ADPCM test blocks with decoded samples
    resample   input and expected output for six rate pairs
"""

import math
import random
import struct
import sys

# ---------------------------------------------------------------- G.711 ----

MULAW_SEG_END = [0x3F, 0x7F, 0xFF, 0x1FF, 0x3FF, 0x7FF, 0xFFF, 0x1FFF]
ALAW_SEG_END = [0x1F, 0x3F, 0x7F, 0xFF, 0x1FF, 0x3FF, 0x7FF, 0xFFF]
MULAW_BIAS = 0x84


def segment_of(magnitude, limits):
    for index, limit in enumerate(limits):
        if magnitude <= limit:
            return index
    return 8


def mulaw_encode(sample):
    magnitude = sample >> 2
    if magnitude < 0:
        magnitude = -magnitude
        mask = 0x7F
    else:
        mask = 0xFF
    magnitude = min(magnitude, 8159) + (MULAW_BIAS >> 2)
    segment = segment_of(magnitude, MULAW_SEG_END)
    if segment >= 8:
        code = 0x7F
    else:
        code = (segment << 4) | ((magnitude >> (segment + 1)) & 0xF)
    return code ^ mask


def mulaw_decode(code):
    value = (~code) & 0xFF
    magnitude = ((value & 0x0F) << 3) + MULAW_BIAS
    magnitude <<= (value & 0x70) >> 4
    return MULAW_BIAS - magnitude if value & 0x80 else magnitude - MULAW_BIAS


def alaw_encode(sample):
    scaled = sample >> 3
    if scaled >= 0:
        magnitude = scaled
        mask = 0xD5
    else:
        magnitude = -scaled - 1
        mask = 0x55
    magnitude = min(magnitude, 4095)
    segment = segment_of(magnitude, ALAW_SEG_END)
    if segment >= 8:
        code = 0x7F
    else:
        if segment < 2:
            low = (magnitude >> 1) & 0xF
        else:
            low = (magnitude >> segment) & 0xF
        code = (segment << 4) | low
    return code ^ mask


def alaw_decode(code):
    value = code ^ 0x55
    magnitude = ((value & 0x0F) << 4) + 8
    segment = (value & 0x70) >> 4
    if segment == 1:
        magnitude += 0x100
    elif segment >= 2:
        magnitude = (magnitude + 0x100) << (segment - 1)
    return magnitude if value & 0x80 else -magnitude


def print_g711():
    for code in range(256):
        print(f"D {code} {mulaw_decode(code)} {alaw_decode(code)}")
    for sample in range(-32768, 32768):
        print(f"E {sample} {mulaw_encode(sample)} {alaw_encode(sample)}")


# ------------------------------------------------------------------ PCM ----

def f32(value):
    return struct.unpack("<f", struct.pack("<f", value))[0]


def round_half_away(value):
    if value >= 0:
        return math.floor(value + 0.5)
    return -math.floor(-value + 0.5)


def decode_linear(encoding, raw):
    if encoding == "u8":
        return f32((raw[0] - 128) / 128.0)
    if encoding == "i16":
        return f32(struct.unpack("<h", raw)[0] / 32768.0)
    if encoding == "i24":
        value = int.from_bytes(raw, "little", signed=True)
        return f32(value / 8388608.0)
    if encoding == "i32":
        return f32(struct.unpack("<i", raw)[0] / 2147483648.0)
    if encoding == "f32":
        return struct.unpack("<f", raw)[0]
    raise ValueError(encoding)


def encode_linear(encoding, value):
    value = f32(value)
    if encoding != "f32":
        # Integer encodings clamp to full scale; IEEE float passes through.
        value = max(-1.0, min(1.0, value))
    if encoding == "u8":
        code = round_half_away(value * 128.0) + 128
        return bytes([max(0, min(255, code))])
    if encoding == "i16":
        code = round_half_away(value * 32768.0)
        return struct.pack("<h", max(-32768, min(32767, code)))
    if encoding == "i24":
        code = round_half_away(float(value) * 8388608.0)
        code = max(-8388608, min(8388607, code))
        return int(code).to_bytes(3, "little", signed=True)
    if encoding == "i32":
        code = round_half_away(float(value) * 2147483648.0)
        code = max(-2147483648, min(2147483647, code))
        return struct.pack("<i", int(code))
    if encoding == "f32":
        return struct.pack("<f", value)
    raise ValueError(encoding)


def print_pcm():
    decode_cases = [
        ("u8", "00"),
        ("u8", "01"),
        ("u8", "7f"),
        ("u8", "80"),
        ("u8", "ff"),
        ("i16", "0080"),
        ("i16", "0100"),
        ("i16", "ffff"),
        ("i16", "0040"),
        ("i16", "ff7f"),
        ("i24", "000080"),
        ("i24", "000000"),
        ("i24", "ffffff"),
        ("i24", "ffff7f"),
        ("i24", "0140f0"),
        ("i32", "00000080"),
        ("i32", "00000000"),
        ("i32", "ffffffff"),
        ("i32", "ffffff7f"),
        ("i32", "00001000"),
        ("f32", "00000000"),
        ("f32", "0000803f"),
        ("f32", "000080bf"),
        ("f32", "00000040"),
        ("f32", "000000c0"),
    ]
    for encoding, raw in decode_cases:
        value = decode_linear(encoding, bytes.fromhex(raw))
        print(f"decode {encoding} {raw} {value!r}")
    values = [
        0.0,
        0.5,
        -0.5,
        1.0,
        -1.0,
        0.25,
        -0.75,
        0.001,
        -0.001,
        0.9999695,
        -0.9999695,
        1.5,
        -1.5,
    ]
    for value in values:
        for encoding in ("u8", "i16", "i24", "i32", "f32"):
            raw = encode_linear(encoding, value)
            print(f"encode {encoding} {f32(value)!r} {raw.hex()}")


# ---------------------------------------------------------------- ADPCM ----

IMA_STEP = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41,
    45, 50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190,
    209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724,
    796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132,
    7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350,
    22385, 24623, 27086, 29794, 32767,
]
IMA_INDEX = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8]
IMA_MAX_INDEX = 88
MS_ADAPTATION = [230, 230, 230, 230, 307, 409, 512, 614, 768, 614, 512, 409,
                 307, 230, 230, 230]
MS_COEFFICIENTS = [(256, 0), (512, -256), (0, 0), (192, 64), (240, 0),
                   (460, -208), (392, -232)]
MS_MIN_DELTA = 16
MS_MAX_DELTA = 1 << 40


def trunc_div(value, divisor):
    """Integer division that truncates toward zero, as Rust's `/` does."""
    quotient = abs(value) // divisor
    return quotient if value >= 0 else -quotient


def clamp(value, low, high):
    return max(low, min(high, value))


def ima_decode_nibble(predictor, index, nibble):
    step = IMA_STEP[index]
    difference = step >> 3
    if nibble & 1:
        difference += step >> 2
    if nibble & 2:
        difference += step >> 1
    if nibble & 4:
        difference += step
    if nibble & 8:
        predictor -= difference
    else:
        predictor += difference
    predictor = clamp(predictor, -32768, 32767)
    index = clamp(index + IMA_INDEX[nibble], 0, IMA_MAX_INDEX)
    return predictor, index


def ima_encode_sample(predictor, index, sample):
    step = IMA_STEP[index]
    difference = sample - predictor
    code = 0
    if difference < 0:
        code = 8
        difference = -difference
    if difference >= step:
        code |= 4
        difference -= step
    if difference >= step >> 1:
        code |= 2
        difference -= step >> 1
    if difference >= step >> 2:
        code |= 1
    predictor, index = ima_decode_nibble(predictor, index, code)
    return code, predictor, index


def ima_encode_block(samples, channels, block_align):
    frames = 1 + (block_align - 4 * channels) * 2 // channels
    block = bytearray(block_align)
    states = []
    for channel in range(channels):
        predictor = samples[channel]
        best = None
        for index in range(IMA_MAX_INDEX + 1):
            current = predictor
            current_index = index
            error = 0
            for frame in range(1, frames):
                _, current, current_index = ima_encode_sample(
                    current, current_index, samples[frame * channels + channel])
                delta = current - samples[frame * channels + channel]
                error += delta * delta
            if best is None or error < best[0]:
                best = (error, index)
        index = best[1]
        block[channel * 4:channel * 4 + 2] = struct.pack("<h", predictor)
        block[channel * 4 + 2] = index
        states.append((predictor, index))
    words = block_align // (4 * channels) - 1
    for word in range(words):
        for channel in range(channels):
            at = (1 + word) * 4 * channels + channel * 4
            for byte_index in range(4):
                frame = 1 + word * 8 + byte_index * 2
                low, predictor, index = ima_encode_sample(
                    states[channel][0], states[channel][1],
                    samples[frame * channels + channel])
                states[channel] = (predictor, index)
                high, predictor, index = ima_encode_sample(
                    states[channel][0], states[channel][1],
                    samples[(frame + 1) * channels + channel])
                states[channel] = (predictor, index)
                block[at + byte_index] = low | (high << 4)
    return bytes(block)


def ima_decode_block(block, channels):
    frames = 1 + (len(block) - 4 * channels) * 2 // channels
    samples = [0] * (frames * channels)
    states = []
    for channel in range(channels):
        predictor = struct.unpack("<h", block[channel * 4:channel * 4 + 2])[0]
        states.append((predictor, block[channel * 4 + 2]))
        samples[channel] = predictor
    words = len(block) // (4 * channels) - 1
    for word in range(words):
        for channel in range(channels):
            at = (1 + word) * 4 * channels + channel * 4
            for byte_index in range(4):
                byte = block[at + byte_index]
                frame = 1 + word * 8 + byte_index * 2
                for offset, nibble in enumerate((byte & 0xF, byte >> 4)):
                    predictor, index = ima_decode_nibble(
                        states[channel][0], states[channel][1], nibble)
                    states[channel] = (predictor, index)
                    samples[(frame + offset) * channels + channel] = predictor
    return samples


def ms_decode_nibble(sample1, sample2, delta, coefficients, nibble):
    prediction = trunc_div(sample1 * coefficients[0] + sample2 * coefficients[1], 256)
    error = nibble - 16 if nibble >= 8 else nibble
    sample = clamp(prediction + delta * error, -32768, 32767)
    delta = clamp(trunc_div(delta * MS_ADAPTATION[nibble], 256), MS_MIN_DELTA, MS_MAX_DELTA)
    return sample, sample1, delta


def ms_decode_block(block, channels, coefficients):
    frames = 2 + (len(block) - 7 * channels) * 8 // (4 * channels)
    samples = [0] * (frames * channels)
    states = []
    for channel in range(channels):
        pair = coefficients[block[channel]]
        delta = struct.unpack("<H", block[channels + channel * 2:channels + channel * 2 + 2])[0]
        sample1 = struct.unpack("<h", block[3 * channels + channel * 2:3 * channels + channel * 2 + 2])[0]
        sample2 = struct.unpack("<h", block[5 * channels + channel * 2:5 * channels + channel * 2 + 2])[0]
        samples[channel] = sample2
        samples[channels + channel] = sample1
        states.append((sample1, sample2, delta, pair))
    header = 7 * channels
    groups = (frames - 2) * channels
    group = 0
    for byte in block[header:]:
        for bit in (4, 0):
            if group == groups:
                break
            nibble = (byte >> bit) & 0xF
            channel = group % channels
            frame = 2 + group // channels
            sample, sample1, delta = ms_decode_nibble(
                states[channel][0], states[channel][1], states[channel][2],
                states[channel][3], nibble)
            states[channel] = (sample, sample1, delta, states[channel][3])
            samples[frame * channels + channel] = sample
            group += 1
    return samples


def ms_encode_block(samples, channels, block_align, predictor):
    frames = 2 + (block_align - 7 * channels) * 8 // (4 * channels)
    block = bytearray(block_align)
    coefficients = MS_COEFFICIENTS[predictor]
    states = []
    for channel in range(channels):
        total = 0
        for frame in range(1, frames):
            total += abs(samples[frame * channels + channel]
                         - samples[(frame - 1) * channels + channel])
        delta = clamp(total // (frames - 1), MS_MIN_DELTA, 65535)
        sample1 = samples[channels + channel]
        sample2 = samples[channel]
        block[channel] = predictor
        block[channels + channel * 2:channels + channel * 2 + 2] = struct.pack("<H", delta)
        block[3 * channels + channel * 2:3 * channels + channel * 2 + 2] = struct.pack("<h", sample1)
        block[5 * channels + channel * 2:5 * channels + channel * 2 + 2] = struct.pack("<h", sample2)
        states.append((sample1, sample2, delta, coefficients))
    header = 7 * channels
    groups = (frames - 2) * channels
    for group in range(groups):
        channel = group % channels
        frame = 2 + group // channels
        sample1, sample2, delta, pair = states[channel]
        prediction = trunc_div(sample1 * pair[0] + sample2 * pair[1], 256)
        error = (samples[frame * channels + channel] - prediction) / delta
        nibble = clamp(round_half_away(error), -8, 7) & 0xF
        sample, sample1, delta = ms_decode_nibble(sample1, sample2, delta, pair, nibble)
        states[channel] = (sample, sample1, delta, pair)
        bit = group * 4
        block[header + bit // 8] |= nibble << (4 - bit % 8)
    return bytes(block)


def sine(frames, rate, frequency, amplitude, phase=0.0):
    return [int(round(amplitude * 32767.0
                      * math.sin(2.0 * math.pi * frequency * frame / rate + phase)))
            for frame in range(frames)]


def interleave(channels):
    frames = min(len(channel) for channel in channels)
    return [channels[channel][frame] for frame in range(frames)
            for channel in range(len(channels))]


def print_adpcm():
    cases = []
    mono = interleave([sine(505, 44100, 997.0, 0.8)])
    cases.append(("ima-mono-sine", 1, 256, ima_encode_block(mono, 1, 256)))
    left = sine(505, 44100, 440.0, 0.7)
    right = sine(505, 44100, 660.0, 0.5, 0.5)
    stereo = interleave([left, right])
    cases.append(("ima-stereo-sine", 2, 512, ima_encode_block(stereo, 2, 512)))
    rng = random.Random(0x1A2B3C)
    noisy = bytearray(48)
    noisy[0:2] = struct.pack("<h", 32767)
    noisy[2] = 88
    noisy[4:6] = struct.pack("<h", -32768)
    noisy[6] = 0
    for index in range(8, 48):
        noisy[index] = rng.randrange(256)
    cases.append(("ima-adversarial", 2, 48, bytes(noisy)))
    ms_mono = interleave([sine(500, 22050, 523.0, 0.6)])
    cases.append(("ms-mono-sine", 1, 256,
                  ms_encode_block(ms_mono, 1, 256, 0)))
    cases.append(("ms-stereo-sine", 2, 512,
                  ms_encode_block(stereo[:1000], 2, 512, 0)))
    rng = random.Random(0x5EED)
    ms_noisy = bytearray(64)
    ms_noisy[0] = 6
    ms_noisy[1] = 3
    ms_noisy[2:4] = struct.pack("<H", 65535)
    ms_noisy[4:6] = struct.pack("<H", 777)
    ms_noisy[6:8] = struct.pack("<h", -32768)
    ms_noisy[8:10] = struct.pack("<h", 32767)
    ms_noisy[10:12] = struct.pack("<h", 0)
    ms_noisy[12:14] = struct.pack("<h", 12345)
    for index in range(14, 64):
        ms_noisy[index] = rng.randrange(256)
    cases.append(("ms-adversarial", 2, 64, bytes(ms_noisy)))
    for name, channels, block_align, block in cases:
        if name.startswith("ima"):
            expected = ima_decode_block(block, channels)
        else:
            expected = ms_decode_block(block, channels, MS_COEFFICIENTS)
        print(f"case {name}")
        print(f"channels {channels}")
        print(f"block {block.hex()}")
        print("expect " + ",".join(str(sample) for sample in expected))


# ------------------------------------------------------------- resample ----

def bessel_i0(x):
    half = x / 2.0
    total = 1.0
    term = 1.0
    for order in range(1, 33):
        factor = half / order
        term *= factor * factor
        total += term
        if term < 1e-17 * total:
            break
    return total


def sinc(x):
    if x == 0.0:
        return 1.0
    return math.sin(math.pi * x) / (math.pi * x)


def kernel(cutoff, half, distance):
    if abs(distance) >= half:
        return 0.0
    ratio = distance / half
    window = bessel_i0(8.0 * math.sqrt(max(0.0, 1.0 - ratio * ratio))) / bessel_i0(8.0)
    return cutoff * sinc(cutoff * distance) * window


def resample(source_rate, target_rate, samples):
    ratio = target_rate / source_rate
    cutoff = 0.95 * min(1.0, ratio)
    half = max(1, min(128, math.ceil(16.0 / cutoff)))
    count = len(samples) * target_rate // source_rate
    output = []
    for index in range(count):
        position = index * source_rate / target_rate
        base = math.floor(position)
        first = base - half + 1
        weights = [kernel(cutoff, half, (first + tap) - position) for tap in range(2 * half)]
        total = sum(weights)
        value = 0.0
        for tap, weight in enumerate(weights):
            index_in = first + tap
            if 0 <= index_in < len(samples):
                value += weight / total * samples[index_in]
        output.append(value)
    return output


def print_resample():
    pairs = [(44100, 48000), (48000, 44100), (48000, 8000), (8000, 48000),
             (22050, 44100), (96000, 44100)]
    for source, target in pairs:
        frames = 200
        samples = [f32(0.6 * math.sin(2.0 * math.pi * 1000.0 * n / source)
                       + 0.2 * math.sin(2.0 * math.pi * 5500.0 * n / source + 0.3))
                   for n in range(frames)]
        expected = resample(source, target, samples)
        print(f"case {source} {target}")
        print("input " + ",".join(repr(sample) for sample in samples))
        print("expect " + ",".join(repr(f32(value)) for value in expected))


def main():
    modes = {
        "g711": print_g711,
        "pcm": print_pcm,
        "adpcm": print_adpcm,
        "resample": print_resample,
    }
    if len(sys.argv) != 2 or sys.argv[1] not in modes:
        sys.exit(f"usage: {sys.argv[0]} {'|'.join(modes)}")
    modes[sys.argv[1]]()


if __name__ == "__main__":
    main()
