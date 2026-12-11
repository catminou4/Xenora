// SPDX-License-Identifier: GPL-3.0-or-later

//! XMA2 and WMA Pro spectral syntax. The format reading is informed by public FFmpeg
//! wmaprodec.c and wma.c at b08d7969c550a804a59511c7b83f2dd8cc0499b8.
//! Numerical codebooks are attributed in tables.rs.

use super::{BitReader, Profile, XmaDecodeError, tables::*};

// At most 28 DPCM band deltas of magnitude 60 and 31 subsequent
// one-byte differential updates can affect one saved factor per frame.
const MAX_SCALE_FACTOR: i32 = 45 + 28 * 60 + 31 * 255;
type Result<T> = std::result::Result<T, XmaDecodeError>;

pub(super) struct SpectralFrame {
    pub channels: Vec<Vec<Vec<f32>>>,
    pub trim_start: usize,
    pub trim_end: usize,
}

#[derive(Clone)]
pub(super) struct StreamParser {
    channels: usize,
    bands: Vec<Vec<usize>>,
    profile: Profile,
}

#[derive(Clone)]
struct ScaleFactors {
    step: i32,
    offsets: Vec<usize>,
    values: Vec<i32>,
}

impl StreamParser {
    pub(super) fn new(profile: Profile) -> Self {
        let channels = profile.channels;
        let sample_rate = profile.sample_rate;
        // XMA uses these four band-layout sampling frequency categories.
        let rate = if profile.xma {
            match sample_rate {
                0..=24000 => 24000,
                24001..=32000 => 32000,
                32001..=44100 => 44100,
                _ => 48000,
            }
        } else {
            sample_rate as usize
        };
        let bands = (0..=profile.partition_shift)
            .map(|shift| band_offsets(profile.frame >> shift, rate))
            .collect();
        Self {
            channels,
            bands,
            profile,
        }
    }

    pub(super) fn parse_frame(&mut self, reader: &mut BitReader<'_>) -> Result<SpectralFrame> {
        let partitions = partitions(reader, &self.profile)?;
        if self.channels > 1 && reader.flag()? {
            if reader.flag()? {
                reader.skip(4 * self.channels * self.channels)?;
            }
            return Err(XmaDecodeError::Unsupported(
                "frame postprocessing transform",
            ));
        }
        // Compression gain is metadata. No optional DRC gain is applied.
        if self.profile.drc {
            reader.skip(8)?;
        }
        let (mut trim_start, mut trim_end) = (0, 0);
        if reader.flag()? {
            if reader.flag()? {
                trim_start = reader.read(self.profile.frame.ilog2() as usize + 1)? as usize;
            }
            if reader.flag()? {
                trim_end = reader.read(self.profile.frame.ilog2() as usize + 1)? as usize;
            }
        }

        let mut saved_scales: Vec<Option<ScaleFactors>> = vec![None; self.channels];
        let mut channels: Vec<Vec<Vec<f32>>> = vec![Vec::new(); self.channels];
        let mut position = vec![0; self.channels];

        while let Some(first) = (0..self.channels)
            .filter(|&c| position[c] < self.profile.frame)
            .min_by_key(|&c| position[c])
        {
            let start = position[first];
            let size = partitions[first][channels[first].len()];
            let group: Vec<_> = (0..self.channels)
                .filter(|&c| {
                    position[c] == start && partitions[c].get(channels[c].len()) == Some(&size)
                })
                .collect();
            let bands = &self.bands[(self.profile.frame / size).ilog2() as usize];
            let blocks = parse_group(
                reader,
                &self.profile,
                size,
                bands,
                &group,
                &channels,
                &mut saved_scales,
            )?;
            for (channel, block) in group.into_iter().zip(blocks) {
                position[channel] += size;
                channels[channel].push(block);
            }
        }

        // Public format reading expects one fill bit before the continuation
        // marker. Its value and that of the marker do not alter the spectrum.
        if self.profile.prefix.is_some() && reader.remaining() != 2 {
            return Err(XmaDecodeError::InvalidFrame(
                "unexpected frame trailer length",
            ));
        }
        if self.profile.prefix.is_some() {
            reader.skip(2)?;
        } else {
            // Unprefixed frame syntax terminates its fill with a set bit, followed by continuation.
            while !reader.flag()? {}
            reader.skip(1)?;
            if reader.remaining() != 0 {
                return Err(XmaDecodeError::InvalidFrame(
                    "unexpected unprefixed trailer",
                ));
            }
        }
        Ok(SpectralFrame {
            channels,
            trim_start,
            trim_end,
        })
    }
}

fn band_offsets(size: usize, rate: usize) -> Vec<usize> {
    let mut offsets = vec![0];
    for &frequency in CRITICAL_FREQ {
        let end = ((size * 2 * usize::from(frequency) / rate + 2) & !3).min(size);
        if end > *offsets.last().expect("initial band boundary") {
            offsets.push(end);
        }
        if end == size {
            break;
        }
    }
    if offsets.len() == 1 {
        offsets.push(size);
    } else {
        *offsets.last_mut().expect("band boundary") = size;
    }
    offsets
}

fn partitions(reader: &mut BitReader<'_>, profile: &Profile) -> Result<Vec<Vec<usize>>> {
    let channels = profile.channels;
    let frame = profile.frame;
    let shift = profile.partition_shift;
    if shift == 0 {
        return Ok(vec![vec![frame]; channels]);
    }
    let minimum = frame >> shift;
    let common = reader.flag()?;
    let mut offsets = vec![0; channels];
    let mut layout = vec![Vec::new(); channels];
    while let Some(start) = offsets.iter().copied().min().filter(|&n| n < frame) {
        let eligible: Vec<_> = offsets
            .iter()
            .enumerate()
            .filter_map(|(c, &position)| (position == start).then_some(c))
            .collect();
        let mut assigned = Vec::new();
        for &c in &eligible {
            if common || eligible.len() == 1 || start == frame - minimum || reader.flag()? {
                assigned.push(c);
            }
        }
        if assigned.is_empty() {
            return Err(XmaDecodeError::InvalidFrame("empty tile partition"));
        }
        let size = if start == frame - minimum {
            minimum
        } else {
            let bits = shift.ilog2() as usize + 1;
            let block_shift = if matches!(shift, 2 | 4) {
                if reader.flag()? {
                    1 + reader.read(bits - 1)? as usize
                } else {
                    0
                }
            } else {
                reader.read(bits)? as usize
            };
            if block_shift > shift {
                return Err(XmaDecodeError::InvalidFrame(
                    "subframe shift exceeds configuration",
                ));
            }
            frame >> block_shift
        };
        if size > frame - start {
            return Err(XmaDecodeError::InvalidFrame("tile exceeds frame"));
        }
        for c in assigned {
            offsets[c] += size;
            layout[c].push(size);
        }
    }
    Ok(layout)
}

fn symbol(reader: &mut BitReader<'_>, book: &[[i16; 2]]) -> Result<usize> {
    let mut node = 0;
    for _ in 0..22 {
        let branch = book[node][usize::from(reader.flag()?)];
        if branch < 0 {
            return Ok((-branch - 1) as usize);
        }
        node = branch as usize;
        if node == 0 || node >= book.len() {
            break;
        }
    }
    Err(XmaDecodeError::InvalidCode("Huffman prefix"))
}

struct ChannelTransform {
    members: Vec<usize>,
    matrix: Vec<f32>,
    bands: Vec<bool>,
}

fn rotation_matrix(reader: &mut BitReader<'_>, n: usize) -> Result<Vec<f32>> {
    let angles = (0..n * (n - 1) / 2)
        .map(|_| reader.read(6))
        .collect::<Result<Vec<_>>>()?;
    let mut matrix = vec![0.; n * n];
    for i in 0..n {
        matrix[i * n + i] = if reader.flag()? { 1. } else { -1. };
    }
    // Each angle describes a rotation/reflection of two basis vectors.
    let mut angles = angles.into_iter();
    for row in 1..n {
        for prior in 0..row {
            let angle = f64::from(angles.next().expect("known number of angles"))
                * std::f64::consts::PI
                / 64.;
            let (sin, cos) = angle.sin_cos();
            for column in 0..n {
                let a = f64::from(matrix[prior * n + column]);
                let b = f64::from(matrix[row * n + column]);
                matrix[prior * n + column] = (a * sin - b * cos) as f32;
                matrix[row * n + column] = (a * cos + b * sin) as f32;
            }
        }
    }
    Ok(matrix)
}

fn read_transform(
    reader: &mut BitReader<'_>,
    channels: usize,
    group_len: usize,
    bands: usize,
) -> Result<Vec<ChannelTransform>> {
    if channels == 1 {
        return Ok(Vec::new());
    }
    if reader.flag()? {
        return Err(XmaDecodeError::Unsupported("channel transform header"));
    }
    let mut remaining: Vec<_> = (0..group_len).collect();
    let mut transforms = Vec::new();
    while !remaining.is_empty() {
        let mut members = Vec::new();
        if remaining.len() > 2 {
            for &member in &remaining {
                if reader.flag()? {
                    members.push(member);
                }
            }
            if members.is_empty() {
                return Err(XmaDecodeError::InvalidFrame(
                    "empty channel transform group",
                ));
            }
            remaining.retain(|member| !members.contains(member));
        } else {
            members = std::mem::take(&mut remaining);
        }
        let count = members.len();
        let matrix = match count {
            1 => continue,
            2 => {
                if reader.flag()? {
                    if reader.flag()? {
                        return Err(XmaDecodeError::Unsupported("stereo transform type"));
                    }
                    continue;
                }
                let gain = if channels == 2 { 1. } else { 0.70703125 };
                vec![gain, -gain, gain, gain]
            }
            _ => {
                if !reader.flag()? {
                    continue;
                }
                if reader.flag()? {
                    rotation_matrix(reader, count)?
                } else {
                    let values = DEFAULT_DECORRELATION
                        .get(count)
                        .filter(|matrix| !matrix.is_empty())
                        .ok_or(XmaDecodeError::Unsupported(
                            "default decorrelation above six channels",
                        ))?;
                    values.to_vec()
                }
            }
        };
        let bands = if reader.flag()? {
            vec![true; bands]
        } else {
            (0..bands).map(|_| reader.flag()).collect::<Result<_>>()?
        };
        transforms.push(ChannelTransform {
            members,
            matrix,
            bands,
        });
    }
    Ok(transforms)
}

fn parse_group(
    reader: &mut BitReader<'_>,
    profile: &Profile,
    size: usize,
    bands: &[usize],
    group: &[usize],
    previous: &[Vec<Vec<f32>>],
    saved: &mut [Option<ScaleFactors>],
) -> Result<Vec<Vec<f32>>> {
    if reader.flag()? {
        let count = reader.read(2)? as usize;
        let count = if count == 0 {
            let width = reader.read(4)? as usize;
            reader.read(width)? as usize + 1
        } else {
            count
        };
        reader.skip(count)?;
    }
    if reader.flag()? {
        return Err(XmaDecodeError::Unsupported("reserved subframe bit"));
    }
    let transform = read_transform(reader, profile.channels, group.len(), bands.len() - 1)?;
    let transmit: Vec<_> = (0..group.len())
        .map(|_| reader.flag())
        .collect::<Result<_>>()?;
    if !transmit.iter().any(|&value| value) {
        return Ok(vec![vec![0.0; size]; group.len()]);
    }

    let explicit_vectors = reader.flag()?;
    let vector_limits = if explicit_vectors {
        (0..group.len())
            .map(|_| {
                let count = reader.read((size / 4).ilog2() as usize + 1)? as usize * 4;
                if count > size {
                    return Err(XmaDecodeError::InvalidFrame("vector count exceeds block"));
                }
                Ok(count)
            })
            .collect::<Result<Vec<_>>>()?
    } else {
        vec![size; group.len()]
    };

    let step = reader.signed(6)?;
    let mut quant = 90 * i32::from(profile.pcm_bits) / 16 + step;
    if step == -32 || step == 31 {
        let direction = if step == -32 { -1 } else { 1 };
        // An unbounded chain is unnecessary for representable audio. Cap
        // the extended quantizer at the range where inverse scaling can
        // still represent finite nonzero floating-point coefficients.
        loop {
            let step = reader.read(5)? as i32;
            quant += direction * step;
            if !(-1024..=1024).contains(&quant) {
                return Err(XmaDecodeError::InvalidCode(
                    "quantizer extension exceeds bound",
                ));
            }
            if step != 31 {
                break;
            }
        }
    }
    let mut quantization = vec![quant; group.len()];
    if group.len() > 1 {
        let width = reader.read(3)? as usize;
        for q in &mut quantization {
            if reader.flag()? {
                *q += reader.read(width)? as i32 + 1;
            }
        }
    }

    let mut scales = Vec::with_capacity(group.len());
    for &channel in group {
        scales.push(read_scales(
            reader,
            size,
            bands,
            previous[channel].is_empty(),
            profile.frame,
            &mut saved[channel],
        )?);
    }
    let mut blocks = Vec::with_capacity(group.len());
    for (&enabled, &limit) in transmit.iter().zip(&vector_limits) {
        blocks.push(if enabled {
            coefficients(reader, size, explicit_vectors, limit)?
        } else {
            vec![0.0; size]
        });
    }
    for transform in transform {
        let n = transform.members.len();
        for (&enabled, band) in transform.bands.iter().zip(bands.windows(2)) {
            for bin in band[0]..band[1] {
                if enabled {
                    let mut input = [0.; 8];
                    for (index, &member) in transform.members.iter().enumerate() {
                        input[index] = blocks[member][bin];
                    }
                    for (row, &member) in transform.members.iter().enumerate() {
                        blocks[member][bin] = transform.matrix[row * n..(row + 1) * n]
                            .iter()
                            .zip(input)
                            .map(|(a, b)| a * b)
                            .sum();
                    }
                } else if profile.channels == 2 {
                    for &member in &transform.members {
                        blocks[member][bin] *= 181. / 128.;
                    }
                }
            }
        }
    }
    for ((block, factors), quant) in blocks.iter_mut().zip(scales).zip(quantization) {
        let max = *factors
            .values
            .iter()
            .max()
            .expect("nonempty scale factor bands");
        for (band, value) in bands.windows(2).zip(factors.values) {
            let exponent = quant - (max - value) * factors.step;
            let gain = 10.0_f64.powf(f64::from(exponent) / 20.0);
            // Reject unrepresentable spectra, including overflow after scaling.
            for coefficient in &mut block[band[0]..band[1]] {
                let scaled = (f64::from(*coefficient) * gain) as f32;
                if !scaled.is_finite() {
                    return Err(XmaDecodeError::InvalidFrame(
                        "nonfinite inverse quantization",
                    ));
                }
                *coefficient = scaled;
            }
        }
    }
    if let Some(lfe) = profile.lfe
        && let Some(index) = group.iter().position(|&c| c == lfe)
    {
        let rate = u64::from(profile.sample_rate);
        let cutoff = ((440 * size as u64 + 3 * (rate / 2) - 1) / rate) as usize;
        blocks[index][cutoff.clamp(4, size)..].fill(0.0);
    }
    Ok(blocks)
}

fn read_scales(
    reader: &mut BitReader<'_>,
    size: usize,
    offsets: &[usize],
    first: bool,
    frame: usize,
    saved: &mut Option<ScaleFactors>,
) -> Result<ScaleFactors> {
    let update = first || reader.flag()?;
    let mut factor = if let Some(old) = saved.as_ref() {
        let old_size = old.offsets.last().copied().expect("saved band boundaries");
        let mut values = Vec::with_capacity(offsets.len() - 1);
        for band in offsets.windows(2) {
            let midpoint = (band[0] + band[1] - 1) * frame / size / 2;
            let old_band = old.offsets[1..]
                .iter()
                .position(|&end| end * frame / old_size >= midpoint)
                .ok_or(XmaDecodeError::InvalidFrame(
                    "scale band resampling overflow",
                ))?;
            values.push(old.values[old_band]);
        }
        ScaleFactors {
            step: old.step,
            offsets: offsets.to_vec(),
            values,
        }
    } else {
        if !update {
            return Err(XmaDecodeError::InvalidFrame(
                "scale factors reused before definition",
            ));
        }
        let step = reader.read(2)? as i32 + 1;
        let mut value = 45 / step;
        let mut values = Vec::with_capacity(offsets.len() - 1);
        for _ in offsets.windows(2) {
            value += symbol(reader, SCALE)? as i32 - 60;
            if value.abs() > MAX_SCALE_FACTOR {
                return Err(XmaDecodeError::InvalidCode("scale factor exceeds bound"));
            }
            values.push(value);
        }
        let factor = ScaleFactors {
            step,
            offsets: offsets.to_vec(),
            values,
        };
        *saved = Some(factor.clone());
        return Ok(factor);
    };
    if update {
        let mut index = 0;
        while index < factor.values.len() {
            let code = symbol(reader, SCALE_RL)?;
            if code == 1 {
                break;
            }
            let (run, level) = if code == 0 {
                let value = reader.read(8)? as i32;
                let run = reader.read(5)? as usize;
                (run, signed_magnitude(reader, value)?)
            } else {
                (
                    usize::from(SCALE_RL_RUN[code]),
                    signed_magnitude(reader, i32::from(SCALE_RL_LEVEL[code]))?,
                )
            };
            index += run;
            let item = factor
                .values
                .get_mut(index)
                .ok_or(XmaDecodeError::InvalidCode(
                    "scale factor run exceeds bands",
                ))?;
            *item += level;
            if item.abs() > MAX_SCALE_FACTOR {
                return Err(XmaDecodeError::InvalidCode("scale factor exceeds bound"));
            }
            index += 1;
        }
        *saved = Some(factor.clone());
    }
    Ok(factor)
}

fn signed_magnitude(reader: &mut BitReader<'_>, magnitude: i32) -> Result<i32> {
    Ok(if reader.flag()? {
        magnitude
    } else {
        -magnitude
    })
}

fn large_value(reader: &mut BitReader<'_>) -> Result<u32> {
    let mut width = 8;
    for size in [16, 24, 31] {
        if !reader.flag()? {
            break;
        }
        width = size;
    }
    reader.read(width)
}

fn vector4(reader: &mut BitReader<'_>) -> Result<[u32; 4]> {
    let code = symbol(reader, VEC4)?;
    if code != 0 {
        let packed = code as u32 - 1;
        return Ok(std::array::from_fn(|i| (packed >> ((3 - i) * 4)) & 15));
    }
    let mut values = [0; 4];
    for pair in values.as_chunks_mut::<2>().0 {
        let code = symbol(reader, VEC2)?;
        if code != 0 {
            let packed = code as u32 - 1;
            pair[0] = packed >> 4;
            pair[1] = packed & 15;
        } else {
            for value in pair {
                let code = symbol(reader, VEC1)? as u32;
                *value = if code == 100 {
                    code + large_value(reader)?
                } else {
                    code
                };
            }
        }
    }
    Ok(values)
}

fn coefficients(
    reader: &mut BitReader<'_>,
    size: usize,
    explicit: bool,
    limit: usize,
) -> Result<Vec<f32>> {
    let (book, runs, levels) = if reader.flag()? {
        (COEF1, COEF1_RUN, COEF1_LEVEL)
    } else {
        (COEF0, COEF0_RUN, COEF0_LEVEL)
    };
    let mut output = vec![0.0; size];
    let mut index = 0;
    let mut zeros = 0;
    let mut run_mode = false;
    while index < limit && (explicit || !run_mode) {
        for value in vector4(reader)? {
            if value == 0 {
                zeros += 1;
                run_mode |= zeros > size / 256;
            } else {
                zeros = 0;
                output[index] = if reader.flag()? {
                    value as f32
                } else {
                    -(value as f32)
                };
            }
            index += 1;
        }
    }
    while index < size {
        let code = symbol(reader, book)?;
        if code == 1 {
            break;
        }
        let (run, magnitude) = if code == 0 {
            let magnitude = large_value(reader)?;
            let run = if !reader.flag()? {
                0
            } else if !reader.flag()? {
                reader.read(2)? as usize + 1
            } else if !reader.flag()? {
                reader.read(size.ilog2() as usize)? as usize + 4
            } else {
                return Err(XmaDecodeError::InvalidCode("coefficient run escape"));
            };
            (run, magnitude)
        } else {
            (usize::from(runs[code]), u32::from(levels[code]))
        };
        index += run;
        let coefficient = output
            .get_mut(index)
            .ok_or(XmaDecodeError::InvalidCode("coefficient run exceeds block"))?;
        *coefficient = if reader.flag()? {
            magnitude as f32
        } else {
            -(magnitude as f32)
        };
        index += 1;
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_32_partition_profile_accepts_minimum_length_blocks() {
        // Common layout, then thirty-one 101 size codes selecting shift five.
        // The last minimum-sized block is implicit.
        let bits: Vec<bool> = std::iter::once(true)
            .chain((0..31).flat_map(|_| [true, false, true]))
            .collect();
        let mut bytes = vec![0; bits.len().div_ceil(8)];
        for (i, bit) in bits.iter().enumerate() {
            bytes[i / 8] |= u8::from(*bit) << (7 - i % 8);
        }
        let profile = Profile::wma(1, 48_000, 0, 16, (5 << 3) | 2, 2048).unwrap();
        let mut reader = BitReader::from_extent(&bytes, bits.len(), None).unwrap();
        assert_eq!(
            partitions(&mut reader, &profile).unwrap(),
            vec![vec![128; 32]]
        );
        assert_eq!(reader.remaining(), 0);
    }

    #[test]
    fn explicit_zero_angle_rotation_preserves_orthogonal_basis() {
        // Three zero angles followed by three positive diagonal signs.
        let bytes = [0, 0, 0x38];
        let mut reader = BitReader::from_extent(&bytes, 21, None).unwrap();
        // Independently compose the three quarter-turn row permutations.
        let matrix = rotation_matrix(&mut reader, 3).unwrap();
        let expected = [0., 0., -1., 0., 1., 0., 1., 0., 0.];
        assert_eq!(matrix, expected);
    }
}
