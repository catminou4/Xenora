#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent mathematical oracle for the X3DAudio spatial engine, the
IMA-ADPCM codec and the XAPOFX DSP effects (#2948).

Written straight from the public documentation (Microsoft Learn x3daudio.h
semantics, Microsoft Multimedia Data Standards Update IMA/DVI ADPCM, public
FXEQ/FXECHO/FXMASTERINGLIMITER parameter documentation) and the documented
Xenora design choices (canonical ITU-R BS.775 speaker azimuths, power
normalized angular panning, peaking biquad sections, circular feedback
delay, envelope-following limiter). The generated vectors are consumed by
oracle.rs; regenerating is deterministic.

Usage: x3daudio_oracle.py [--check]  — writes or verifies oracle_vectors.txt
"""

import math
import struct
import sys
import os

# ---------------------------------------------------------------------------
# IMA/DVI ADPCM reference decoder, Microsoft Multimedia Data Standards Update.
# ---------------------------------------------------------------------------

IMA_STEPS = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45,
    50, 55, 60, 66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230,
    253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796, 876, 963,
    1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024,
    3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623,
    27086, 29794, 32767,
]
IMA_INDEX = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8]


def ima_decode_nibble(predictor, index, nibble):
    step = IMA_STEPS[index]
    diff = step >> 3
    if nibble & 1:
        diff += step >> 2
    if nibble & 2:
        diff += step >> 1
    if nibble & 4:
        diff += step
    if nibble & 8:
        predictor -= diff
    else:
        predictor += diff
    predictor = max(-32768, min(32767, predictor))
    index = max(0, min(88, index + IMA_INDEX[nibble]))
    return predictor, index


def ima_decode_block(block, channels, frames):
    """Decode one interleaved IMA block to per-channel integer samples."""
    state = []
    per_channel = []
    for channel in range(channels):
        predictor = struct.unpack_from("<h", block, channel * 4)[0]
        index = block[channel * 4 + 2]
        assert index <= 88
        state.append([predictor, index])
        per_channel.append([predictor])
    position = 4 * channels
    while position + 4 * channels <= len(block) and len(per_channel[0]) < frames:
        for channel in range(channels):
            for word in range(4):
                byte = block[position + channel * 4 + word]
                for nibble in (byte & 0xF, byte >> 4):
                    if len(per_channel[channel]) < frames:
                        predictor, idx = ima_decode_nibble(
                            state[channel][0], state[channel][1], nibble
                        )
                        state[channel] = [predictor, idx]
                        per_channel[channel].append(predictor)
        position += 4 * channels
    out = []
    for frame in range(frames):
        for channel in range(channels):
            sample = per_channel[channel][frame] if frame < len(per_channel[channel]) else 0
            out.append(sample / 32768.0)
    return out


def ima_encode_block(samples, channels):
    """Encode per-channel integer samples into one standard IMA block. The
    first sample of every channel is the header predictor."""
    frames = len(samples[0])
    words = (frames - 1 + 7) // 8
    block = bytearray()
    state = []
    for channel in range(channels):
        predictor = samples[channel][0]
        block += struct.pack("<hBB", predictor, 0, 0)
        state.append([predictor, 0])
    # Quantize the remaining samples per channel.
    nibbles = [[] for _ in range(channels)]
    for channel in range(channels):
        for frame in range(1, frames):
            predictor, index = state[channel]
            step = IMA_STEPS[index]
            difference = samples[channel][frame] - predictor
            nibble = 8 if difference < 0 else 0
            magnitude = abs(difference)
            if magnitude >= step:
                nibble |= 4
                magnitude -= step
            if magnitude >= step >> 1:
                nibble |= 2
                magnitude -= step >> 1
            if magnitude >= step >> 2:
                nibble |= 1
            nibbles[channel].append(nibble)
            state[channel] = list(ima_decode_nibble(predictor, index, nibble))
        while len(nibbles[channel]) < words * 8:
            nibbles[channel].append(0)
    # Emit rounds of one 32-bit word per channel, low nibble first.
    for round_index in range(words):
        for channel in range(channels):
            base = round_index * 8
            value = 0
            for position in range(8):
                value |= nibbles[channel][base + position] << (position * 4)
            block += struct.pack("<I", value)
    return bytes(block)


# ---------------------------------------------------------------------------
# X3DAudio spatial calculations following the documented Xenora design.
# ---------------------------------------------------------------------------

DEGREE = math.pi / 180.0
TWO_PI = 2.0 * math.pi


def speakers(mask):
    """Canonical speakers of a layout: (bit, azimuth radians, is_lfe) in
    ascending bit order. Positive azimuth clockwise toward the right."""
    names = [
        (0x1, -30.0), (0x2, 30.0), (0x4, 0.0), (0x8, None),
        (0x10, "BL"), (0x20, "BR"), (0x40, -15.0), (0x80, 15.0),
        (0x100, 180.0), (0x200, -90.0), (0x400, 90.0),
    ]
    if mask & 0x200:
        back = 150.0
    elif mask == 0x33:
        back = 135.0
    else:
        back = 110.0
    out = []
    for bit, azimuth in names:
        if not mask & bit:
            continue
        if azimuth is None:
            out.append((bit, 0.0, True))
        elif azimuth == "BL":
            out.append((bit, -back * DEGREE, False))
        elif azimuth == "BR":
            out.append((bit, back * DEGREE, False))
        else:
            out.append((bit, azimuth * DEGREE, False))
    return out


def wrap(angle):
    wrapped = angle % TWO_PI
    return 0.0 if abs(wrapped - TWO_PI) < 1e-6 else wrapped


def angular_distance(a, b):
    difference = (a - b) % TWO_PI
    return min(difference, TWO_PI - difference)


def pan(azimuth_world, positional):
    """Power normalized angular panning over the circularly adjacent speaker
    pair bracketing the azimuth, including the wraparound arc."""
    weights = {}
    if len(positional) == 1:
        weights[positional[0][0]] = 1.0
        return weights
    ordered = sorted(positional, key=lambda entry: entry[1])
    bracket = None
    for index in range(len(ordered) - 1):
        if ordered[index][1] <= azimuth_world <= ordered[index + 1][1]:
            bracket = (ordered[index], ordered[index + 1])
            break
    if bracket is None:
        last = ordered[-1]
        first = ordered[0]
        bracket = (last, (first[0], first[1] + TWO_PI))
    (ia, az_a), (ib, az_b) = bracket
    # On the wraparound arc an azimuth below the first speaker is measured
    # one turn forward.
    target = azimuth_world + TWO_PI if azimuth_world < az_a else azimuth_world
    span = az_b - az_a
    toward_a = target - az_a
    toward_b = az_b - target
    if span < 1e-6 or toward_a < 1e-6:
        weights[ia] = 1.0
    elif toward_b < 1e-6:
        weights[ib] = 1.0
    else:
        wa = 1.0 - toward_a / span
        wb = 1.0 - toward_b / span
        norm = math.sqrt(wa * wa + wb * wb)
        weights[ia] = wa / norm
        weights[ib] = wb / norm
    return weights


def default_volume(distance):
    return 1.0 if distance <= 1.0 else 1.0 / distance


def evaluate_curve(points, distance):
    if distance <= 0.0:
        return points[0][1]
    for index in range(len(points) - 1):
        a, b = points[index], points[index + 1]
        if distance <= b[0]:
            span = b[0] - a[0]
            if span <= 0.0:
                return b[1]
            position = (distance - a[0]) / span
            return a[1] + (b[1] - a[1]) * position
    return points[-1][1]


def mono_matrix(listener_front, emitter_offset, mask, volume):
    """Azimuth of a mono emitter and the panning matrix row for it."""
    dst = speakers(mask)
    positional = [(index, wrap(spk[1])) for index, spk in enumerate(dst) if not spk[2]]
    x, y, z = emitter_offset
    fx, fy, fz = listener_front
    horizontal = math.hypot(x, z)
    azimuth = math.atan2(x, z)
    weights = pan(wrap(azimuth), positional)
    row = [0.0] * len(dst)
    for index, weight in weights.items():
        row[index] = volume * weight
    return azimuth, row


# ---------------------------------------------------------------------------
# Vector generation.
# ---------------------------------------------------------------------------

def generate():
    lines = []

    # --- IMA ADPCM mono: a slow sine hand-quantized by the encoder. ---
    frames = 41
    mono = [[int(12000 * math.sin(frame / 6.0)) for frame in range(frames)]]
    block = ima_encode_block(mono, 1)
    expected = ima_decode_block(block, 1, frames)
    lines.append("ima_mono_block " + block.hex())
    lines.append("ima_mono_frames %d" % frames)
    lines.append("ima_mono_expected " + " ".join("%.9g" % value for value in expected))

    # --- IMA ADPCM stereo: independent sines per channel. ---
    frames = 33
    stereo = [
        [int(9000 * math.sin(frame / 5.0)) for frame in range(frames)],
        [int(7000 * math.cos(frame / 7.0)) for frame in range(frames)],
    ]
    block = ima_encode_block(stereo, 2)
    expected = ima_decode_block(block, 2, frames)
    lines.append("ima_stereo_block " + block.hex())
    lines.append("ima_stereo_frames %d" % frames)
    lines.append("ima_stereo_expected " + " ".join("%.9g" % value for value in expected))

    # --- Spatial: mono emitter at canonical directions in stereo. ---
    for name, offset in [
        ("front", (0.0, 0.0, 2.0)),
        ("left", (-2.0, 0.0, 0.5)),
        ("right", (2.0, 0.0, 0.5)),
        ("rear", (0.0, 0.0, -2.0)),
    ]:
        distance = math.sqrt(sum(v * v for v in offset))
        volume = default_volume(distance / 1.0)
        azimuth, row = mono_matrix((0.0, 0.0, 1.0), offset, 0x3, volume)
        lines.append(
            "stereo_%s %s"
            % (name, " ".join("%.9g" % value for value in row))
        )

    # --- Spatial: mono emitter in 5.1 at the same directions. ---
    for name, offset in [
        ("front", (0.0, 0.0, 2.0)),
        ("left", (-2.0, 0.0, 0.0)),
        ("rear", (0.0, 0.0, -2.0)),
    ]:
        distance = math.sqrt(sum(v * v for v in offset))
        volume = default_volume(distance / 1.0)
        azimuth, row = mono_matrix((0.0, 0.0, 1.0), offset, 0x3F, volume)
        lines.append(
            "surround_%s %s"
            % (name, " ".join("%.9g" % value for value in row))
        )

    # --- Distance curve: multi-segment linear volume curve. ---
    curve = [(0.0, 1.0), (0.25, 0.8), (0.5, 0.4), (1.0, 0.1)]
    samples = []
    for normalized in [0.0, 0.1, 0.25, 0.4, 0.5, 0.75, 1.0, 2.0]:
        samples.append(evaluate_curve(curve, normalized))
    lines.append("curve_values " + " ".join("%.9g" % value for value in samples))

    # --- Doppler: approach versus recession at 100 units per second. ---
    # emitter moving toward listener at 100: factor = c / (c - 100)
    c = 343.5
    lines.append("doppler_approach %.9g" % (c / (c - 100.0)))
    lines.append("doppler_recede %.9g" % (c / (c + 100.0)))
    # listener moving toward emitter at 100: factor = (c + 100) / c
    lines.append("doppler_listener %.9g" % ((c + 100.0) / c))

    # --- FXEcho impulse response: delay exactly one quantum frame. ---
    # Input impulse then silence; wet=dry=0.5, feedback=0.5, delay 4 frames.
    rate_scale = 1.0
    delay_frames, feedback, wet, dry = 4, 0.5, 0.5, 0.5
    line = [0.0] * (delay_frames + 2)
    cursor = 0
    impulse = [1.0] + [0.0] * 15
    echo_out = []
    for sample in impulse:
        read = (cursor + len(line) - delay_frames) % len(line)
        delayed = line[read]
        line[cursor] = sample + delayed * feedback
        echo_out.append(sample * dry + delayed * wet)
        cursor = (cursor + 1) % len(line)
    lines.append("echo_impulse " + " ".join("%.9g" % value for value in echo_out))

    # --- FXEQ frequency response of one band at its center and far off. ---
    def biquad_peaking(rate, center, gain, bandwidth):
        omega = 2.0 * math.pi * center / rate
        sine = math.sin(omega)
        alpha = sine * math.sinh(math.log(2.0) / 2.0 * bandwidth * omega / sine)
        # square root: the cookbook constant squares at the center frequency
        a = math.sqrt(gain)
        b0 = 1.0 + alpha * a
        b1 = -2.0 * math.cos(omega)
        b2 = 1.0 - alpha * a
        a0 = 1.0 + alpha / a
        a1 = -2.0 * math.cos(omega)
        a2 = 1.0 - alpha / a
        return (b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0)

    def response(coeffs, rate, frequency):
        b0, b1, b2, a1, a2 = coeffs
        omega = 2.0 * math.pi * frequency / rate
        cw = complex(math.cos(omega), -math.sin(omega))
        cw2 = complex(math.cos(2 * omega), -math.sin(2 * omega))
        numerator = b0 + b1 * cw + b2 * cw2
        denominator = 1.0 + a1 * cw + a2 * cw2
        return abs(numerator / denominator)

    # The documented FXEQ gain is the linear amplitude ratio at the center
    # frequency (the range 0.126 to 7.94 spans -18 dB to +18 dB). The oracle
    # encodes the documented behavior directly: amplitude at the center
    # frequency equals the gain parameter exactly, independently of any
    # filter realization.
    lines.append("eq_documented_center %.9g" % 4.0)
    # The realization vectors use the cookbook coefficients with the square
    # root correction the documented semantics require.
    coeffs = biquad_peaking(48000, 800.0, 4.0, 1.0)
    lines.append("eq_center_gain %.9g" % response(coeffs, 48000, 800.0))
    lines.append("eq_nyquist_gain %.9g" % response(coeffs, 48000, 20000.0))
    lines.append("eq_low_gain %.9g" % response(coeffs, 48000, 40.0))

    # --- FXEcho analytic taps: unity impulse, wet=dry=feedback=0.5, one ---
    # millisecond of delay (48 frames at 48 kHz). The closed form is
    # geometric: frame zero carries the dry impulse and every echo tap
    # multiplies the previous one by the feedback.
    taps = [0.5]
    value = 0.5
    for _ in range(5):
        taps.append(value)
        value *= 0.5
    lines.append("echo_taps " + " ".join("%.9g" % value for value in taps))

    # --- FXMasteringLimiter steady state: loudness five hundred means ---
    # the threshold is one half of full scale, so sustained hot input
    # settles at one half and never exceeds one.
    lines.append("limiter_steady_peak %.9g" % 0.5)

    return "\n".join(lines) + "\n"


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    target = os.path.join(here, "oracle_vectors.txt")
    content = generate()
    if "--check" in sys.argv:
        with open(target) as handle:
            if handle.read() != content:
                print("oracle_vectors.txt is not reproducible", file=sys.stderr)
                sys.exit(1)
        print("oracle_vectors.txt is reproducible")
        return
    with open(target, "w") as handle:
        handle.write(content)
    print("oracle_vectors.txt written")


if __name__ == "__main__":
    main()
