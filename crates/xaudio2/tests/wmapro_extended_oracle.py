#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Original WMA Pro extended syntax and independent full-waveform references.

Public FFmpeg n7.1 revision b08d7969c550a804a59511c7b83f2dd8cc0499b8,
libavcodec/wmaprodata.h, wmaprodec.c, wma.c, wma_common.c (LGPL-2.1+).
Only numerical table facts and frame syntax inform the encoder; the spectral
sample expectations below are explicit algebraic values, independent of any
decoder.

The LFE case witnesses the intended frequency cutoff interpretation. The
published FFmpeg code zeros its temporary array before inverse quantization
then writes the spectrum into that same array, so the effective output of
that decoder is uncertain without an independent execution. This fixture
does not assert an observed FFmpeg, Xbox or Windows result.
"""
import argparse
import math
import struct

from xma_decode_oracle import OUT, bits, packed

BANDS = {128: 14, 2048: 26}


def finish(body, more=False):
    body += "0" + bits(int(more), 1)
    return packed(bits(15 + len(body), 15) + body)


def quantizer(delta, extensions=()):
    return bits(delta & 0x3F, 6) + "".join(bits(x, 5) for x in extensions)


def table1(size, spectrum):
    # Numerical codewords are obtained by cumulative Kraft intervals in
    # the listed order of the public coefficient table:
    # symbol2 run0 level1=00; symbol102 run0 level2=011;
    # escape symbol0=111100010; EOB symbol1=1111111.
    out = "1"
    cursor = 0
    for index, magnitude in spectrum:
        run = index - cursor
        if run == 0 and abs(magnitude) in (1, 2):
            out += "00" if abs(magnitude) == 1 else "011"
        else:
            out += "111100010" + "0" + bits(abs(magnitude), 8)
            if run == 0:
                out += "0"
            elif run <= 4:
                out += "10" + bits(run - 1, 2)
            else:
                out += "110" + bits(run - 4, size.bit_length() - 1)
        out += bits(int(magnitude > 0), 1)
        cursor = index + 1
    return out + "1111111"


def fixed_frame(channels, spectra, default_coupling):
    size = 2048
    body = "00" + "00"  # no postprocessing, trimming, extension, reserved flag
    body += "0" + "1" * channels  # group every channel
    body += "101" if default_coupling else "0"  # apply default matrix all bands
    body += "".join(bits(int(bool(spectrum)), 1) for spectrum in spectra)
    body += "1" + bits(0, (size // 4).bit_length()) * channels
    body += quantizer(10) + "0" * (3 + channels)
    body += ("00" + "1" * BANDS[size]) * channels
    for spectrum in spectra:
        if spectrum:
            body += table1(size, spectrum)
    return finish(body)


def full_waveform(size, index, coefficients):
    return sum(
        -2.0 * value / (size * 32768.0)
        * math.cos(math.pi / size * (index + 0.5 + size / 2) * (k + 0.5))
        for k, value in coefficients
    )


def initial_window(size, spectra):
    return [
        full_waveform(size, i, spectrum)
        * math.sin(math.pi * (i + 0.5) / (2 * size))
        for i in range(size)
        for spectrum in spectra
    ]


def default_matrix():
    raw = fixed_frame(3, [[(0, 1)], [(0, 1)], [(0, -2)]], True)
    # Three-channel matrix in wmaprodata.h; only its product with [1,1,-2]
    # is required here. Literal matrix coefficients are public numeric facts.
    rotated = (
        0.578125 + 0.707031 - 2 * 0.410156,
        0.578125 - 0.707031 - 2 * 0.410156,
        0.578125 + 2 * 0.816406,
    )
    pcm = initial_window(2048, [[(0, level * 100000)] for level in rotated])
    return raw, pcm


def lfe_case():
    # For N=2048 at 48kHz the published cutoff is floor(20.27)=20.
    # Bin19 must survive, bin20 is beyond the intended cutoff.
    raw = fixed_frame(4, [[], [], [], [(19, 1), (20, 2)]], False)
    cutoff = initial_window(2048, [[], [], [], [(19, 100000)]])
    full = initial_window(2048, [[], [], [], [(19, 100000), (20, 200000)]])
    return raw, cutoff, full


def partition_header(count):
    # Four-bit partition exponent (16 subframes) permits maximum-size flag
    # then a two-bit exponent offset; five exponent bits (32 subframes)
    # use the direct three-bit shift. The final 128 is implied.
    code = {16: "111", 32: "101"}[count]
    return "1" + code * (count - 1) + "0"  # fixed layout, no trimming


def partition_case(count):
    size = count * 128
    body = partition_header(count)
    silence = body
    spectra = []
    for i in range(count):
        # Escape positive quantizer 31 + 1 and negative -32 - 3.
        # Quantizer extension 31 is also exercised at the third block,
        # producing 90 - 32 - 31 - 1 = 26.
        if i == 0:
            encoded_quant, quant = quantizer(31, (1,)), 122
        elif i == 1:
            encoded_quant, quant = quantizer(-32, (3,)), 55
        elif i == 2:
            encoded_quant, quant = quantizer(-32, (31, 1)), 26
        else:
            encoded_quant, quant = quantizer(0), 90
        sign = 1 if i % 2 == 0 else -1
        body += "001" + "1" + bits(0, 6) + encoded_quant
        body += "00" + "1" * BANDS[128] if i == 0 else "0"
        body += table1(128, [(0, sign)])
        silence += "000"
        spectra.append([(0, sign * 10 ** (quant / 20.0))])
    # The frame starts with size/2 historical samples. Superimpose full
    # length-256 waveforms in time; each 128 tile has a sine window. The
    # following all-silent frame exposes the remaining lapped first frame.
    pcm = [0.0] * (size * 2)
    for tile, spectrum in enumerate(spectra):
        start = size // 2 + tile * 128 - 64
        for i in range(256):
            pcm[start + i] += (
                full_waveform(128, i, spectrum)
                * math.sin(math.pi * (i + 0.5) / 256)
            )
    return finish(body, True), finish(silence), pcm


def pcm_bytes(samples):
    return struct.pack(f"<{len(samples)}f", *samples)


def generate():
    raw, pcm = default_matrix()
    products = {
        "default-coupling.wma": raw,
        "default-coupling.f32": pcm_bytes(pcm),
    }
    raw, cutoff, full = lfe_case()
    products.update({"lfe-cutoff.wma": raw,
                     "lfe-cutoff.f32": pcm_bytes(cutoff),
                     "lfe-full.f32": pcm_bytes(full)})
    for count in (16, 32):
        first, second, pcm = partition_case(count)
        products.update({
            f"partition-{count}-first.wma": first,
            f"partition-{count}-second.wma": second,
            f"partition-{count}.f32": pcm_bytes(pcm),
        })
    return products


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    for name, data in generate().items():
        path = OUT / name
        if args.check:
            if path.read_bytes() != data:
                raise SystemExit(f"fixture differs: {path}")
        else:
            path.write_bytes(data)


if __name__ == "__main__":
    main()
