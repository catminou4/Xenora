#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Independent RFC 9639 oracle for the `xenora-audio-codecs` FLAC tests.

This script is a standalone FLAC encoder: it writes markers, metadata blocks,
frame headers, all four subframe types, Rice-coded residuals and both frame
checksums from the rules in RFC 9639, and it prints the PCM it expects a
conforming decoder to produce. It never imports, runs or reads the Rust
decoder, libFLAC, the `flac` tool, FFmpeg or any other FLAC implementation.

Output is a line-oriented text stream:

    case <name>
    stream <hex bytes>
    channels <n>
    bits <n>
    rate <n>
    frames <n>
    expect <comma-separated interleaved samples>

Corrupt cases print `corrupt <reason>` instead of `expect`. A metadata case
also prints `meta <block kinds>`, `vendor <text>`, `picture-data <length>` and
`tracks <count>`.
"""

import math
import struct
import sys

# -------------------------------------------------------------- helpers ----


def crc8(data):
    crc = 0
    for byte in data:
        crc ^= byte
        for _ in range(8):
            crc = ((crc << 1) ^ 0x07) & 0xFF if crc & 0x80 else (crc << 1) & 0xFF
    return crc


def crc16(data):
    crc = 0
    for byte in data:
        crc ^= byte << 8
        for _ in range(8):
            crc = ((crc << 1) ^ 0x8005) & 0xFFFF if crc & 0x8000 else (crc << 1) & 0xFFFF
    return crc


class BitWriter:
    def __init__(self):
        self.bits = []

    def write(self, value, count):
        for index in range(count - 1, -1, -1):
            self.bits.append((value >> index) & 1)

    def write_signed(self, value, count):
        self.write(value & ((1 << count) - 1), count)

    def write_unary(self, value):
        self.bits.extend([0] * value)
        self.bits.append(1)

    def write_bytes(self, data):
        for byte in data:
            self.write(byte, 8)

    def align(self):
        while len(self.bits) % 8:
            self.bits.append(0)

    def to_bytes(self):
        assert len(self.bits) % 8 == 0
        out = bytearray()
        for start in range(0, len(self.bits), 8):
            byte = 0
            for bit in self.bits[start:start + 8]:
                byte = (byte << 1) | bit
            out.append(byte)
        return bytes(out)


def coded_number(value):
    """Encode a frame or sample number in the UTF-8-like FLAC code."""
    if value < 0x80:
        return bytes([value])
    table = [
        (0x800, 2, 0xC0),
        (0x10000, 3, 0xE0),
        (0x200000, 4, 0xF0),
        (0x4000000, 5, 0xF8),
        (0x80000000, 6, 0xFC),
        (0x1000000000, 7, 0xFE),
    ]
    for limit, length, prefix in table:
        if value < limit:
            out = []
            remaining = value
            for _ in range(length - 1):
                out.append(0x80 | (remaining & 0x3F))
                remaining >>= 6
            out.append(prefix | remaining)
            return bytes(reversed(out))
    raise ValueError("a coded number is at most 36 bits")


BLOCK_RATES = {
    88200: 1,
    176400: 2,
    192000: 3,
    8000: 4,
    16000: 5,
    22050: 6,
    24000: 7,
    32000: 8,
    44100: 9,
    48000: 10,
    96000: 11,
}
BLOCK_SIZES = {192: 1, 576: 2, 1152: 3, 2304: 4, 4608: 5}
DEPTHS = {8: 1, 12: 2, 16: 4, 20: 5, 24: 6, 32: 7}
ASSIGNMENTS = {"left-side": 8, "side-right": 9, "mid-side": 10}


def block_size_code(size):
    if size in BLOCK_SIZES:
        return BLOCK_SIZES[size], None
    if size >= 256 and size & (size - 1) == 0 and size <= 32768:
        return size.bit_length() - 1, None
    if size <= 256:
        return 6, (size - 1, 8)
    return 7, (size - 1, 16)


def rate_code(rate):
    if rate in BLOCK_RATES:
        return BLOCK_RATES[rate], None
    if rate % 1000 == 0 and rate // 1000 <= 255:
        return 12, (rate // 1000, 8)
    if rate <= 65535:
        return 13, (rate, 16)
    if rate % 10 == 0 and rate // 10 <= 65535:
        return 14, (rate // 10, 16)
    raise ValueError(f"sample rate {rate} cannot be coded")


# ------------------------------------------------------------- metadata ----


def metadata_block(kind, payload, last):
    header = bytes([(0x80 if last else 0) | kind]) + len(payload).to_bytes(3, "big")
    return header + payload


def streaminfo(min_block, max_block, rate, channels, bits, total, md5=b"\x00" * 16):
    packed = (rate << 44) | ((channels - 1) << 41) | ((bits - 1) << 36) | total
    return (
        struct.pack(">HH", min_block, max_block)
        + b"\x00\x00\x00"
        + b"\x00\x00\x00"
        + packed.to_bytes(8, "big")
        + md5
    )


def seek_table(points):
    out = bytearray()
    for sample, offset, samples in points:
        out += struct.pack(">QQH", sample, offset, samples)
    return bytes(out)


def vorbis_comment(vendor, fields):
    out = bytearray(struct.pack("<I", len(vendor)))
    out += vendor.encode()
    out += struct.pack("<I", len(fields))
    for field in fields:
        encoded = field.encode()
        out += struct.pack("<I", len(encoded))
        out += encoded
    return bytes(out)


def picture(picture_type, mime, description, width, height, depth, colors, data):
    out = bytearray(struct.pack(">I", picture_type))
    out += struct.pack(">I", len(mime)) + mime.encode()
    out += struct.pack(">I", len(description)) + description.encode()
    out += struct.pack(">IIII", width, height, depth, colors)
    out += struct.pack(">I", len(data)) + data
    return bytes(out)


def cuesheet(lead_in, is_cd, tracks):
    out = bytearray(b"1234567890123".ljust(128, b"\x00"))
    out += struct.pack(">Q", lead_in)
    out += bytes([0x80 if is_cd else 0]) + b"\x00" * 258
    out += bytes([len(tracks)])
    for offset, number, indices in tracks:
        out += struct.pack(">Q", offset)
        out += bytes([number])
        out += b"\x00" * 12
        out += b"\x00" + b"\x00" * 13
        out += bytes([len(indices)])
        for index_offset, index_number in indices:
            out += struct.pack(">Q", index_offset) + bytes([index_number]) + b"\x00" * 3
    return bytes(out)


# -------------------------------------------------------------- subframes ----


def fixed_prediction(samples, order, index):
    if order == 0:
        return 0
    if order == 1:
        return samples[index - 1]
    if order == 2:
        return 2 * samples[index - 1] - samples[index - 2]
    if order == 3:
        return 3 * samples[index - 1] - 3 * samples[index - 2] + samples[index - 3]
    return (
        4 * samples[index - 1]
        - 6 * samples[index - 2]
        + 4 * samples[index - 3]
        - samples[index - 4]
    )


def lpc_prediction(samples, coefficients, shift, index):
    total = 0
    for tap, coefficient in enumerate(coefficients):
        total += coefficient * samples[index - 1 - tap]
    return total >> shift


def write_residual(writer, residual, block_size, order, partition_order, escape):
    partitions = 1 << partition_order
    per_partition = block_size >> partition_order
    chunks = []
    index = 0
    for partition in range(partitions):
        count = per_partition - order if partition == 0 else per_partition
        chunks.append(residual[index:index + count])
        index += count
    if escape:
        writer.write(0, 2)
        writer.write(partition_order, 4)
        for chunk in chunks:
            width = 1
            for value in chunk:
                width = max(width, value.bit_length() + 1)
            assert width <= 31, "an escaped partition holds at most 31 bits"
            writer.write(15, 4)
            writer.write(width, 5)
            for value in chunk:
                writer.write_signed(value, width)
        return
    # Pick the Rice parameter that keeps every quotient below 64.
    def parameter_for(chunk):
        top = 0
        for value in chunk:
            folded = value << 1 if value >= 0 else ((-value) << 1) - 1
            top = max(top, folded)
        return max(0, top.bit_length() - 6)

    params = [parameter_for(chunk) for chunk in chunks]
    method = 0 if all(param <= 14 for param in params) else 1
    writer.write(method, 2)
    writer.write(partition_order, 4)
    parameter_bits = 4 if method == 0 else 5
    limit = (1 << parameter_bits) - 2
    for chunk, param in zip(chunks, params):
        param = min(param, limit)
        writer.write(param, parameter_bits)
        for value in chunk:
            folded = value << 1 if value >= 0 else ((-value) << 1) - 1
            writer.write_unary(folded >> param)
            if param:
                writer.write(folded & ((1 << param) - 1), param)


def write_subframe(writer, samples, bits, spec, block_size):
    kind = spec["kind"]
    wasted = spec.get("wasted", 0)
    if wasted:
        for value in samples:
            assert value % (1 << wasted) == 0, "wasted bits need zero low bits"
    reduced = [value >> wasted for value in samples]
    effective = bits - wasted
    writer.write(0, 1)
    if kind == "constant":
        writer.write(0b000000, 6)
    elif kind == "verbatim":
        writer.write(0b000001, 6)
    elif kind == "fixed":
        order = spec["order"]
        writer.write(8 + order, 6)
    elif kind == "lpc":
        order = spec["order"]
        writer.write(31 + order, 6)
    else:
        raise ValueError(kind)
    if wasted:
        writer.write(1, 1)
        writer.write_unary(wasted - 1)
    else:
        writer.write(0, 1)

    if kind == "constant":
        value = reduced[0]
        assert all(sample == value for sample in reduced)
        writer.write_signed(value, effective)
    elif kind == "verbatim":
        for value in reduced:
            writer.write_signed(value, effective)
    elif kind == "fixed":
        order = spec["order"]
        for value in reduced[:order]:
            writer.write_signed(value, effective)
        residual = [
            reduced[index] - fixed_prediction(reduced, order, index)
            for index in range(order, block_size)
        ]
        for value in residual:
            assert -0x80000000 < value < 0x80000000, "residual out of range"
        write_residual(
            writer,
            residual,
            block_size,
            order,
            spec.get("partition_order", 0),
            spec.get("escape", False),
        )
    else:
        order = spec["order"]
        precision = spec["precision"]
        shift = spec["shift"]
        coefficients = spec["coefficients"]
        assert 1 <= precision <= 15 and 0 <= shift <= 15
        assert len(coefficients) == order
        assert all(-(1 << (precision - 1)) <= c < (1 << (precision - 1)) for c in coefficients)
        for value in reduced[:order]:
            writer.write_signed(value, effective)
        writer.write(precision - 1, 4)
        writer.write_signed(shift, 5)
        for coefficient in coefficients:
            writer.write_signed(coefficient, precision)
        residual = [
            reduced[index] - lpc_prediction(reduced, coefficients, shift, index)
            for index in range(order, block_size)
        ]
        for value in residual:
            assert -0x80000000 < value < 0x80000000, "residual out of range"
        write_residual(
            writer,
            residual,
            block_size,
            order,
            spec.get("partition_order", 0),
            spec.get("escape", False),
        )


# ----------------------------------------------------------------- frames ----


def decorrelate(audio, assignment, bits):
    if assignment == "independent":
        return audio, [bits] * len(audio)
    left, right = audio
    if assignment == "left-side":
        return [left, [a - b for a, b in zip(left, right)]], [bits, bits + 1]
    if assignment == "side-right":
        return [[a - b for a, b in zip(left, right)], right], [bits + 1, bits]
    if assignment == "mid-side":
        return [
            [(a + b) >> 1 for a, b in zip(left, right)],
            [a - b for a, b in zip(left, right)],
        ], [bits, bits + 1]
    raise ValueError(assignment)


def build_frame(
    blocking,
    number,
    rate,
    bits,
    channels,
    assignment,
    audio,
    specs,
    corrupt_header_crc=False,
    corrupt_frame_crc=False,
    number_bytes=None,
    rate_override=None,
):
    block_size = len(audio[0])
    coded, coded_bits = decorrelate(audio, assignment, bits)
    header = BitWriter()
    header.write(0x7FFC, 15)
    header.write(1 if blocking == "variable" else 0, 1)
    size_code, size_field = block_size_code(block_size)
    header.write(size_code, 4)
    if rate_override is None:
        rate_field, rate_value = rate_code(rate)
    else:
        rate_field, rate_value = rate_override
    header.write(rate_field, 4)
    if assignment == "independent":
        header.write(channels - 1, 4)
    else:
        header.write(ASSIGNMENTS[assignment], 4)
    header.write(DEPTHS[bits], 3)
    header.write(0, 1)
    header.write_bytes(number_bytes if number_bytes is not None else coded_number(number))
    if size_field is not None:
        header.write(size_field[0], size_field[1])
    if rate_value is not None:
        header.write(rate_value[0], rate_value[1])
    assert len(header.bits) % 8 == 0, "the frame header must be byte aligned"
    header_bytes = header.to_bytes()
    checksum = crc8(header_bytes)
    if corrupt_header_crc:
        checksum ^= 0x5A
    writer = BitWriter()
    writer.write_bytes(header_bytes)
    writer.write(checksum, 8)
    for channel in range(len(coded)):
        write_subframe(writer, coded[channel], coded_bits[channel], specs[channel], block_size)
    writer.align()
    frame = writer.to_bytes()
    frame_crc = crc16(frame)
    if corrupt_frame_crc:
        frame_crc ^= 0x1234
    return frame + struct.pack(">H", frame_crc)


def build_stream(
    rate,
    bits,
    channels,
    assignment,
    blocking,
    frames,
    metadata=None,
    rate_override=None,
    total_samples=None,
):
    """Assemble a complete FLAC stream.

    `frames` is a list of dicts with `audio` (per-channel samples) and `specs`
    (one subframe spec per coded channel), or `number_bytes` for a corrupt
    coded number.
    """
    audio_channels = len(frames[0]["audio"])
    assert audio_channels == channels
    block_sizes = [len(frame["audio"][0]) for frame in frames]
    minimum = min(block_sizes[:-1]) if len(block_sizes) > 1 else block_sizes[0]
    maximum = max(block_sizes)
    total = total_samples if total_samples is not None else sum(block_sizes)

    if metadata is None:
        meta = metadata_block(0, streaminfo(minimum, maximum, rate, channels, bits, total), True)
    else:
        meta = b"".join(metadata)

    stream = bytearray(b"fLaC")
    stream += meta
    position = 0
    for index, frame in enumerate(frames):
        number = position if blocking == "variable" else index
        stream += build_frame(
            blocking,
            number,
            rate,
            bits,
            channels,
            assignment,
            frame["audio"],
            frame["specs"],
            corrupt_header_crc=frame.get("corrupt_header_crc", False),
            corrupt_frame_crc=frame.get("corrupt_frame_crc", False),
            number_bytes=frame.get("number_bytes"),
            rate_override=rate_override if index == 0 or rate_override is not None else None,
        )
        position += len(frame["audio"][0])
    combined = [
        [value for frame in frames for value in frame["audio"][channel]]
        for channel in range(len(frames[0]["audio"]))
    ]
    return bytes(stream), total, interleave(combined)


def interleave(audio):
    return [audio[channel][index] for index in range(len(audio[0])) for channel in range(len(audio))]


def sine(frames, amplitude, period, phase=0.0, offset=0):
    return [
        int(round(amplitude * math.sin(2.0 * math.pi * (index + offset) / period + phase)))
        for index in range(frames)
    ]


# ------------------------------------------------------------------ cases ----

CASES = []


def add_case(name, stream, expected, channels, bits, rate, total, extra=""):
    CASES.append(
        {
            "name": name,
            "stream": stream,
            "expected": expected,
            "channels": channels,
            "bits": bits,
            "rate": rate,
            "total": total,
            "extra": extra,
        }
    )


def verbatim(count):
    return [{"kind": "verbatim"} for _ in range(count)]


def case_constant():
    first = [8] * 192
    second = [-100] * 192
    frames = [
        {"audio": [first], "specs": [{"kind": "constant", "wasted": 1}]},
        {"audio": [second], "specs": [{"kind": "constant"}]},
    ]
    stream, total, expected = build_stream(8000, 8, 1, "independent", "fixed", frames)
    add_case("constant-mono-8-bit", stream, expected, 1, 8, 8000, total)


def case_verbatim_stereo():
    left = sine(1024, 12000, 57.0)
    right = sine(1024, 9000, 83.0, phase=0.5)
    frames = [
        {"audio": [left, right], "specs": verbatim(2)},
        {"audio": [left, right], "specs": verbatim(2)},
    ]
    stream, total, expected = build_stream(48000, 16, 2, "independent", "fixed", frames)
    add_case("verbatim-stereo-16-bit", stream, expected, 2, 16, 48000, total)


def case_fixed_orders():
    audio = [sine(64, 6000 - order * 700, 11.0 + order, offset=order) for order in range(5)]
    specs = [{"kind": "fixed", "order": order} for order in range(5)]
    stream, total, expected = build_stream(
        44100, 16, 5, "independent", "fixed", [{"audio": audio, "specs": specs}]
    )
    add_case("fixed-orders-0-to-4", stream, expected, 5, 16, 44100, total)


def case_lpc_orders():
    audio = [sine(64, 5000 - channel * 300, 13.0 + channel) for channel in range(8)]
    frames = []
    for frame in range(4):
        specs = []
        for channel in range(8):
            order = 1 + channel + 8 * frame
            shift = channel % 3
            coefficients = [1 << shift] + [0] * (order - 1)
            specs.append(
                {
                    "kind": "lpc",
                    "order": order,
                    "precision": 4 + channel % 5,
                    "shift": shift,
                    "coefficients": coefficients,
                }
            )
        frames.append({"audio": audio, "specs": specs})
    stream, total, expected = build_stream(96000, 16, 8, "independent", "fixed", frames)
    add_case("lpc-orders-1-to-32", stream, expected, 8, 16, 96000, total)


def case_wasted_bits():
    first = [value * 8 for value in sine(256, 1500, 23.0)]
    second = [value * 2 for value in sine(256, 1400, 19.0)]
    frames = [
        {"audio": [first], "specs": [{"kind": "verbatim", "wasted": 3}]},
        {"audio": [second], "specs": [{"kind": "fixed", "order": 2, "wasted": 1}]},
    ]
    stream, total, expected = build_stream(44100, 16, 1, "independent", "fixed", frames)
    add_case("wasted-bits-3-and-1", stream, expected, 1, 16, 44100, total)


def case_bit_depth(bits, assignment, channels, rate, block, name):
    if channels == 2 and assignment != "independent":
        audio = [
            sine(block, 0.45 * (1 << (bits - 1)), 31.0),
            sine(block, 0.35 * (1 << (bits - 1)), 43.0, phase=0.25),
        ]
    else:
        audio = [
            sine(block, (0.4 - 0.03 * channel) * (1 << (bits - 1)), 17.0 + 7 * channel)
            for channel in range(channels)
        ]
    specs = [{"kind": "fixed", "order": channel % 5} for channel in range(channels)]
    stream, total, expected = build_stream(
        rate, bits, channels, assignment, "fixed", [{"audio": audio, "specs": specs}]
    )
    add_case(name, stream, expected, channels, bits, rate, total)


def case_channel_counts():
    for channels in (3, 4, 5, 6, 7, 8):
        audio = [
            sine(192, 8000 - 400 * channel, 13.0 + 3 * channel) for channel in range(channels)
        ]
        stream, total, expected = build_stream(
            44100, 16, channels, "independent", "fixed",
            [{"audio": audio, "specs": verbatim(channels)}],
        )
        add_case(f"channels-{channels}", stream, expected, channels, 16, 44100, total)


def case_assignments():
    left = sine(192, 14000, 29.0)
    right = sine(192, 11000, 41.0, phase=0.3)
    for assignment in ("left-side", "side-right", "mid-side"):
        stream, total, expected = build_stream(
            44100, 16, 2, assignment, "fixed",
            [{"audio": [left, right], "specs": verbatim(2)}],
        )
        add_case(f"assignment-{assignment}", stream, expected, 2, 16, 44100, total)


def case_blocksizes():
    audio = [[1234] * 65535]
    stream, total, expected = build_stream(
        44100, 16, 1, "independent", "fixed",
        [{"audio": audio, "specs": [{"kind": "constant"}]}],
    )
    add_case("blocksize-65535", stream, expected, 1, 16, 44100, total)


def case_short_final():
    frames = []
    for index, length in enumerate((16, 16, 16, 7)):
        channel = sine(length, 4000, 9.0, offset=index * 16)
        frames.append({"audio": [channel], "specs": [{"kind": "verbatim"}]})
    stream, total, expected = build_stream(8000, 16, 1, "independent", "fixed", frames)
    add_case("short-final-frame", stream, expected, 1, 16, 8000, total)


def case_variable_blocking():
    frames = []
    for index, length in enumerate((192, 128, 64)):
        channel = sine(length, 5000, 15.0, offset=index * 100)
        frames.append({"audio": [channel], "specs": [{"kind": "fixed", "order": 1}]})
    stream, total, expected = build_stream(48000, 16, 1, "independent", "variable", frames)
    add_case("variable-blocking", stream, expected, 1, 16, 48000, total)


def case_sample_rates():
    for rate, name, header_code in (
        (44100, "rate-table-44100", None),
        (100000, "rate-khz-100000", None),
        (12340, "rate-hz-12340", None),
        (70000, "rate-tens-70000", None),
        (44100, "rate-from-streaminfo", 0),
    ):
        audio = [[321] * 192]
        stream, total, expected = build_stream(
            44100 if header_code is not None else rate,
            16, 1, "independent", "fixed",
            [{"audio": audio, "specs": [{"kind": "constant"}]}],
            rate_override=None if header_code is None else (header_code, None),
        )
        add_case(name, stream, expected, 1, 16, 44100 if header_code is not None else rate, total)


def case_partitioned():
    audio = [sine(64, 7000, 12.0)]
    for partition_order, escape, name in (
        (2, False, "partition-order-2"),
        (1, True, "escaped-partition"),
    ):
        stream, total, expected = build_stream(
            44100, 16, 1, "independent", "fixed",
            [{"audio": audio, "specs": [{
                "kind": "fixed", "order": 2,
                "partition_order": partition_order, "escape": escape,
            }]}],
        )
        add_case(name, stream, expected, 1, 16, 44100, total)


def case_metadata():
    audio = [[42] * 192]
    metadata = [
        metadata_block(0, streaminfo(192, 192, 44100, 1, 16, 192), False),
        metadata_block(1, b"\x00" * 16, False),
        metadata_block(2, b"XENO\x01\x02", False),
        metadata_block(3, seek_table([(0, 0, 192)]), False),
        metadata_block(4, vorbis_comment("xenora-oracle", ["TITLE=oracle", "ARTIST=none"]), False),
        metadata_block(5, cuesheet(88200, True, [
            (0, 1, [(0, 1)]),
            (44100, 170, []),
        ]), False),
        metadata_block(6, picture(3, "image/png", "cover", 1, 1, 24, 0, b"PNGDATA"), False),
        metadata_block(42, b"abc", True),
    ]
    stream, total, expected = build_stream(
        44100, 16, 1, "independent", "fixed",
        [{"audio": audio, "specs": [{"kind": "constant"}]}],
        metadata=metadata,
    )
    extra = "meta 0,1,2,3,4,5,6,42\nvendor xenora-oracle\npicture-data 7\ntracks 2"
    add_case("metadata-blocks", stream, expected, 1, 16, 44100, total, extra)


def case_corrupt():
    audio = [[100] * 192]
    base = {"audio": audio, "specs": [{"kind": "constant"}]}

    def corrupt(name, reason, stream):
        CASES.append({
            "name": name, "stream": stream, "expected": None,
            "channels": 1, "bits": 16, "rate": 44100, "total": 0,
            "corrupt": reason, "extra": "",
        })

    frame = dict(base)
    frame["corrupt_header_crc"] = True
    stream, _, _ = build_stream(44100, 16, 1, "independent", "fixed", [frame])
    corrupt("bad-header-crc", "crc", stream)

    frame = dict(base)
    frame["corrupt_frame_crc"] = True
    stream, _, _ = build_stream(44100, 16, 1, "independent", "fixed", [frame])
    corrupt("bad-frame-crc", "crc", stream)

    frame = dict(base)
    frame["number_bytes"] = coded_number(5)
    stream, _, _ = build_stream(44100, 16, 1, "independent", "variable", [frame])
    corrupt("invalid-sample-number", "number", stream)

    frame = dict(base)
    frame["number_bytes"] = bytes([0xC0, 0xBF])
    stream, _, _ = build_stream(44100, 16, 1, "independent", "variable", [frame])
    corrupt("overlong-coded-number", "number", stream)

    stream, _, _ = build_stream(44100, 16, 1, "independent", "fixed", [dict(base)])
    corrupt("truncated-final-frame", "truncated", stream[:-3])


def build_all():
    case_constant()
    case_verbatim_stereo()
    case_fixed_orders()
    case_lpc_orders()
    case_wasted_bits()
    case_bit_depth(12, "independent", 1, 44100, 192, "bit-depth-12")
    case_bit_depth(20, "mid-side", 2, 96000, 576, "bit-depth-20-mid-side")
    case_bit_depth(24, "independent", 6, 192000, 256, "bit-depth-24-six-channels")
    case_bit_depth(32, "left-side", 2, 48000, 192, "bit-depth-32-left-side")
    case_channel_counts()
    case_assignments()
    case_blocksizes()
    case_short_final()
    case_variable_blocking()
    case_sample_rates()
    case_partitioned()
    case_metadata()
    case_corrupt()


def print_cases():
    build_all()
    for case in CASES:
        print(f"case {case['name']}")
        print(f"stream {case['stream'].hex()}")
        print(f"channels {case['channels']}")
        print(f"bits {case['bits']}")
        print(f"rate {case['rate']}")
        print(f"total {case['total']}")
        if case["expected"] is None:
            print(f"corrupt {case['corrupt']}")
        else:
            print("expect " + ",".join(str(sample) for sample in case["expected"]))
        if case["extra"]:
            print(case["extra"])


def main():
    if len(sys.argv) != 2 or sys.argv[1] != "streams":
        sys.exit(f"usage: {sys.argv[0]} streams")
    print_cases()


if __name__ == "__main__":
    main()
