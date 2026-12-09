// SPDX-License-Identifier: GPL-3.0-or-later

//! A Vorbis I decoder, from the published specification only.
//!
//! The decoder follows the decode process of Vorbis I section 4.3: read the
//! packet type, mode and window flags, decode one floor per channel, decode
//! the residue vectors in submap order, undo the square polar coupling,
//! multiply each floor curve by its residue vector, run the inverse MDCT with
//! the lapping window, and overlap-add the result with the previous block.
//!
//! Output is interleaved signed 16-bit PCM. The first block only primes the
//! decoder, as section 4.3.8 says, and the last block is trimmed to the
//! granule position of the end-of-stream page.
//!
//! Floor types 0 and 1 are decoded. Floor 0 follows the LSP curve equations of
//! section 6.2.3; floor 1 follows the line drawing of section 7.2.4. No known
//! encoder after Xiph.Org's beta 4 writes floor 0, so its checks use the
//! synthetic vector in `tests/vorbis_oracle.py`.
//!
//! Chained Ogg logical streams are decoded. Each link gets fresh codec state,
//! its own three headers and its own end-of-stream granule trim. The output is
//! the concatenation of the links in physical-stream order; use
//! [`VorbisDecoder::chain_infos`] to read the sample rate and channel count of
//! each link.

pub mod bitreader;
pub mod codebook;
pub mod floor;
pub mod floor0;
mod floor_table;
pub mod residue;

#[cfg(test)]
mod vectors;

use std::f32::consts::PI;

use crate::CodecError;
use crate::ogg::PacketReader;
use crate::vorbis::bitreader::{BitReader, ilog};
use crate::vorbis::codebook::Codebook;
use crate::vorbis::floor::Floor1;
use crate::vorbis::floor0::Floor0;
use crate::vorbis::residue::Residue;

/// What the identification and comment headers of a stream declare.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VorbisInfo {
    /// The number of audio channels.
    pub channels: usize,
    /// The sample rate in hertz.
    pub sample_rate: u32,
    /// The maximum bitrate hint, zero when absent.
    pub maximum_bitrate: i32,
    /// The nominal bitrate hint, zero when absent.
    pub nominal_bitrate: i32,
    /// The minimum bitrate hint, zero when absent.
    pub minimum_bitrate: i32,
    /// The short block size, the power of two a short block uses.
    pub blocksize_short: usize,
    /// The long block size.
    pub blocksize_long: usize,
    /// The vendor string of the comment header.
    pub vendor: String,
    /// The comment fields of the comment header.
    pub comments: Vec<String>,
}

/// One channel mapping of the setup header.
#[derive(Debug, Clone)]
struct Mapping {
    submaps: usize,
    mux: Vec<usize>,
    floors: Vec<usize>,
    residues: Vec<usize>,
    coupling: Vec<(usize, usize)>,
}

/// One mode of the setup header.
#[derive(Debug, Clone, Copy)]
struct Mode {
    blockflag: bool,
    mapping: usize,
}

/// One floor configuration.
#[derive(Debug, Clone)]
enum Floor {
    Zero(Floor0),
    One(Floor1),
}

/// Everything the setup header declares.
#[derive(Debug, Clone)]
struct Setup {
    channels: usize,
    short: usize,
    long: usize,
    codebooks: Vec<Codebook>,
    floors: Vec<Floor>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
    modes: Vec<Mode>,
}

/// The per-stream decode state: lapped samples, scratch buffers and caches.
#[derive(Debug, Default)]
struct State {
    lapped: Vec<Vec<f32>>,
    previous_size: usize,
    spectrum: Vec<Vec<f32>>,
    curve: Vec<Vec<f32>>,
    bundle: Vec<Vec<f32>>,
    do_not_decode: Vec<bool>,
    skip: Vec<bool>,
    windows: Vec<(u32, Vec<f32>)>,
    tables: Vec<(usize, Vec<f32>)>,
    produced: u64,
}

/// One decoded Vorbis logical stream.
#[derive(Debug)]
struct Stream {
    setup: Setup,
    state: State,
}

impl Stream {
    fn new(setup: Setup) -> Self {
        let channels = setup.channels;
        let half = setup.long / 2;
        Self {
            state: State {
                lapped: vec![Vec::new(); channels],
                spectrum: vec![vec![0.0; half]; channels],
                curve: vec![vec![0.0; half]; channels],
                bundle: vec![vec![0.0; half]; channels],
                do_not_decode: vec![false; channels],
                skip: vec![false; channels],
                ..State::default()
            },
            setup,
        }
    }

    /// Decode one audio packet into `out`, interleaved.
    ///
    /// Returns true when the packet produced samples, which needs at least
    /// one previous block.
    fn decode_audio(&mut self, packet: &[u8], out: &mut Vec<i16>) -> Result<bool, CodecError> {
        let Stream { setup, state } = self;
        let mut reader = BitReader::new(packet);
        if reader.read_bit()? != 0 {
            // Not an audio packet: ignore it, as section 4.3 asks.
            return Ok(false);
        }
        let mode_number = if setup.modes.len() > 1 {
            let bits = ilog(setup.modes.len() as u32 - 1);
            reader.read_bits(bits)? as usize
        } else {
            0
        };
        let Some(&mode) = setup.modes.get(mode_number) else {
            return Err(CodecError::Format("a Vorbis mode number is out of range"));
        };
        let long = mode.blockflag;
        let n = if long { setup.long } else { setup.short };
        let (previous_long, next_long) = if long {
            (reader.read_bit()? == 1, reader.read_bit()? == 1)
        } else {
            (false, false)
        };
        let half = n / 2;
        let Some(mapping) = setup.mappings.get(mode.mapping) else {
            return Err(CodecError::Format(
                "a Vorbis mapping number is out of range",
            ));
        };

        for channel in 0..setup.channels {
            let submap = mapping.mux[channel];
            let floor_number = mapping.floors[submap];
            let floor = &setup.floors[floor_number];
            match floor {
                Floor::Zero(floor) => match floor.read_packet(&mut reader, &setup.codebooks)? {
                    Some(packet) => {
                        state.do_not_decode[channel] = false;
                        floor.synthesise(&packet, &mut state.curve[channel][..half]);
                    }
                    None => {
                        state.do_not_decode[channel] = true;
                        state.curve[channel][..half].fill(0.0);
                    }
                },
                Floor::One(floor) => match floor.read_packet(&mut reader, &setup.codebooks)? {
                    Some(packet) => {
                        state.do_not_decode[channel] = false;
                        floor.synthesise(&packet, &mut state.curve[channel][..half]);
                    }
                    None => {
                        state.do_not_decode[channel] = true;
                        state.curve[channel][..half].fill(0.0);
                    }
                },
            }
        }

        for &(magnitude, angle) in &mapping.coupling {
            if !state.do_not_decode[magnitude] || !state.do_not_decode[angle] {
                state.do_not_decode[magnitude] = false;
                state.do_not_decode[angle] = false;
            }
        }

        for submap in 0..mapping.submaps {
            let residue_number = mapping.residues[submap];
            let Some(residue) = setup.residues.get(residue_number) else {
                return Err(CodecError::Format(
                    "a Vorbis residue number is out of range",
                ));
            };
            let mut count = 0usize;
            for channel in 0..setup.channels {
                if mapping.mux[channel] == submap {
                    state.skip[count] = state.do_not_decode[channel];
                    state.bundle[count].fill(0.0);
                    count += 1;
                }
            }
            residue.decode(
                &mut reader,
                half,
                &state.skip[..count],
                &setup.codebooks,
                &mut state.bundle[..count],
            )?;
            let mut index = 0usize;
            for channel in 0..setup.channels {
                if mapping.mux[channel] == submap {
                    state.spectrum[channel][..half].copy_from_slice(&state.bundle[index][..half]);
                    index += 1;
                }
            }
        }

        // Inverse coupling, in reverse order, on the residue vectors.
        for &(magnitude, angle) in mapping.coupling.iter().rev() {
            for index in 0..half {
                let m = state.spectrum[magnitude][index];
                let a = state.spectrum[angle][index];
                let (new_m, new_a) = if m > 0.0 {
                    if a > 0.0 { (m, m - a) } else { (m + a, m) }
                } else if a > 0.0 {
                    (m, m + a)
                } else {
                    (m - a, m)
                };
                state.spectrum[magnitude][index] = new_m;
                state.spectrum[angle][index] = new_a;
            }
        }

        let window = window_for(
            &mut state.windows,
            setup.short,
            n,
            long,
            previous_long,
            next_long,
        );

        let hop = state.previous_size / 4 + n / 4;
        out.clear();
        out.resize(hop * setup.channels, 0);
        let first = state.previous_size == 0;
        for channel in 0..setup.channels {
            for index in 0..half {
                state.spectrum[channel][index] *= state.curve[channel][index];
            }
            let mut time = vec![0f32; n];
            let _ = &time;
            imdct(
                &mut state.tables,
                n,
                &state.spectrum[channel][..half],
                &mut time,
            );
            for (sample, &weight) in time.iter_mut().zip(window.iter()) {
                *sample *= weight;
            }
            if !first {
                let offset = state.previous_size as isize / 4 - n as isize / 4;
                let lapped = &state.lapped[channel];
                for index in 0..hop {
                    let mut value = lapped.get(index).copied().unwrap_or(0.0);
                    let source = index as isize - offset;
                    if source >= 0 && (source as usize) < n {
                        value += time[source as usize];
                    }
                    let sample = (value * 32768.0).round().clamp(-32768.0, 32767.0);
                    out[index * setup.channels + channel] = sample as i16;
                }
            }
            state.lapped[channel].clear();
            state.lapped[channel].extend_from_slice(&time[half..]);
        }
        state.previous_size = n;
        Ok(!first)
    }

    /// Emit the samples between the last returned block and `total`.
    ///
    /// The right half of the last block holds the remaining signal. A decoder
    /// returns exactly the number of samples the granule position of the last
    /// page declares, so the tail is written from that half and zero-padded
    /// when the position runs past it.
    fn finish_to(&mut self, total: usize, out: &mut Vec<i16>) {
        let channels = self.setup.channels;
        let produced = self.state.produced as usize;
        if total <= produced {
            let keep = total.saturating_sub(produced.saturating_sub(out.len() / channels));
            out.truncate(keep * channels);
            self.state.produced = total as u64;
            return;
        }
        let extra = total - produced;
        let base = out.len() / channels;
        out.resize((base + extra) * channels, 0);
        for index in 0..extra {
            for (channel, lapped) in self.state.lapped.iter().enumerate() {
                let value = lapped.get(index).copied().unwrap_or(0.0);
                let sample = (value * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
                out[(base + index) * channels + channel] = sample;
            }
        }
        self.state.produced = total as u64;
    }
}

/// A streaming Ogg Vorbis decoder.
///
/// Push bytes, then call [`VorbisDecoder::next_block`] until it returns `None` for
/// the pushed bytes. Header packets are consumed by the decoder itself, so the
/// first block of samples needs one extra block of look-ahead.
#[derive(Debug)]
pub struct VorbisDecoder {
    reader: PacketReader,
    headers: Vec<Vec<u8>>,
    stream: Option<Stream>,
    serial: Option<u32>,
    chains: Vec<VorbisInfo>,
    frames: Vec<u64>,
    out: Vec<i16>,
    done: bool,
}

impl Default for VorbisDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl VorbisDecoder {
    /// Make an empty decoder.
    pub fn new() -> Self {
        Self {
            reader: PacketReader::new(),
            headers: Vec::with_capacity(3),
            stream: None,
            serial: None,
            chains: Vec::new(),
            frames: Vec::new(),
            out: Vec::new(),
            done: false,
        }
    }

    /// Append Ogg bytes.
    ///
    /// Bytes may arrive after the end of a logical stream. A following
    /// beginning-of-stream page with a new serial number starts the next link.
    pub fn push(&mut self, bytes: &[u8]) {
        self.reader.push(bytes);
        if !bytes.is_empty() {
            self.done = false;
        }
    }

    /// The information of the last decoded logical stream.
    pub fn info(&self) -> Option<&VorbisInfo> {
        self.chains.last()
    }

    /// The information of every decoded logical stream, in decode order.
    ///
    /// A chained physical stream can hold links with different sample rates or
    /// channel counts. The interleaved output is the concatenation of the
    /// links; this slice supplies the format of each part.
    pub fn chain_infos(&self) -> &[VorbisInfo] {
        &self.chains
    }

    /// The number of PCM frames that each finished logical stream produced.
    ///
    /// One entry is appended when a link's end-of-stream packet is decoded,
    /// after that link's granule trim. A truncated final link has no entry.
    pub fn chain_frames(&self) -> &[u64] {
        &self.frames
    }

    /// Take the next block of interleaved 16-bit samples.
    ///
    /// `None` means the pushed bytes are used up: push more, or stop when
    /// [`VorbisDecoder::is_finished`] is true.
    pub fn next_block(&mut self) -> Result<Option<&[i16]>, CodecError> {
        loop {
            if self.done {
                return Ok(None);
            }
            let Some(packet) = self.reader.next_packet()? else {
                self.done = self.reader.is_finished();
                return Ok(None);
            };
            if packet.bos {
                self.start_link(packet)?;
                continue;
            }
            if let Some(stream) = self.stream.as_mut() {
                if Some(packet.serial) != self.serial {
                    return Err(CodecError::Format(
                        "a Vorbis audio packet belongs to another logical stream",
                    ));
                }
                let eos = packet.eos;
                let granule = packet.granule;
                let produced = stream.decode_audio(&packet.data, &mut self.out)?;
                if produced {
                    stream.state.produced += (self.out.len() / stream.setup.channels) as u64;
                    if let (true, Some(granule)) = (eos, granule) {
                        let total = usize::try_from(granule).unwrap_or(usize::MAX);
                        stream.finish_to(total, &mut self.out);
                    }
                }
                if eos {
                    self.frames.push(stream.state.produced);
                }
                if produced {
                    if self.out.is_empty() {
                        continue;
                    }
                    return Ok(Some(&self.out));
                }
                continue;
            }
            if self.serial.is_none() {
                return Err(CodecError::Format(
                    "the first Vorbis packet is not a beginning-of-stream packet",
                ));
            }
            if Some(packet.serial) != self.serial {
                return Err(CodecError::Format(
                    "a Vorbis header packet belongs to another logical stream",
                ));
            }
            self.headers.push(packet.data);
            if self.headers.len() == 3 {
                self.build()?;
            }
        }
    }

    /// True when the end-of-stream page was decoded and every packet was
    /// taken.
    pub fn is_finished(&self) -> bool {
        self.done
    }

    /// Decode every packet that was pushed and return the interleaved
    /// samples.
    pub fn decode_all(&mut self) -> Result<Vec<i16>, CodecError> {
        let mut samples = Vec::new();
        while let Some(block) = self.next_block()? {
            samples.extend_from_slice(block);
        }
        Ok(samples)
    }

    /// Start a new logical stream at its beginning-of-stream packet.
    ///
    /// The Ogg reader permits this only after the previous stream's
    /// end-of-stream page and only with a new serial number. The codec state,
    /// the header set and the output block of the old link are not reused.
    fn start_link(&mut self, packet: crate::ogg::Packet) -> Result<(), CodecError> {
        if self.serial.is_some() && !self.headers.is_empty() {
            return Err(CodecError::Format(
                "a Vorbis logical stream ended before its three headers",
            ));
        }
        self.stream = None;
        self.out.clear();
        self.serial = Some(packet.serial);
        self.done = false;
        self.headers.clear();
        self.headers.push(packet.data);
        if self.headers.len() == 3 {
            self.build()?;
        }
        Ok(())
    }

    fn build(&mut self) -> Result<(), CodecError> {
        let identification = &self.headers[0];
        let comments = &self.headers[1];
        let setup_packet = &self.headers[2];
        if !identification.starts_with(&[1, b'v', b'o', b'r', b'b', b'i', b's']) {
            return Err(CodecError::Format(
                "the first Vorbis packet is not an identification header",
            ));
        }
        let mut reader = BitReader::new(&identification[7..]);
        if reader.read_bits(32)? != 0 {
            return Err(CodecError::Format("the Vorbis version is not zero"));
        }
        let channels = reader.read_bits(8)? as usize;
        if channels == 0 {
            return Err(CodecError::Format("a Vorbis stream has no channels"));
        }
        let sample_rate = reader.read_bits(32)?;
        if sample_rate == 0 {
            return Err(CodecError::Format("a Vorbis stream has no sample rate"));
        }
        let maximum_bitrate = reader.read_bits(32)? as i32;
        let nominal_bitrate = reader.read_bits(32)? as i32;
        let minimum_bitrate = reader.read_bits(32)? as i32;
        let short_exponent = reader.read_bits(4)?;
        let long_exponent = reader.read_bits(4)?;
        if !(6..=13).contains(&short_exponent) || !(6..=13).contains(&long_exponent) {
            return Err(CodecError::Format("a Vorbis block size is out of range"));
        }
        if short_exponent > long_exponent {
            return Err(CodecError::Format(
                "the Vorbis short block is larger than the long block",
            ));
        }
        let short = 1usize << short_exponent;
        let long = 1usize << long_exponent;
        if reader.read_bit()? != 1 {
            return Err(CodecError::Format(
                "the Vorbis identification header has no framing bit",
            ));
        }
        if !comments.starts_with(&[3, b'v', b'o', b'r', b'b', b'i', b's']) {
            return Err(CodecError::Format(
                "the second Vorbis packet is not a comment header",
            ));
        }
        let (vendor, fields) = read_comments(&comments[7..])?;
        let info = VorbisInfo {
            channels,
            sample_rate,
            maximum_bitrate,
            nominal_bitrate,
            minimum_bitrate,
            blocksize_short: short,
            blocksize_long: long,
            vendor,
            comments: fields,
        };
        let setup = parse_setup(setup_packet, channels, short, long)?;
        self.stream = Some(Stream::new(setup));
        self.chains.push(info);
        self.headers.clear();
        Ok(())
    }
}

/// Read the vendor string and the comment fields of a comment header.
fn read_comments(payload: &[u8]) -> Result<(String, Vec<String>), CodecError> {
    let mut offset = 0usize;
    let mut take = |count: usize| -> Result<&[u8], CodecError> {
        let end = offset
            .checked_add(count)
            .ok_or(CodecError::Format("a Vorbis comment length overflows"))?;
        let slice = payload
            .get(offset..end)
            .ok_or(CodecError::Format("a Vorbis comment header ended early"))?;
        offset = end;
        Ok(slice)
    };
    let length = u32::from_le_bytes(take(4)?.try_into().expect("four bytes")) as usize;
    let vendor = String::from_utf8_lossy(take(length)?).into_owned();
    let count = u32::from_le_bytes(take(4)?.try_into().expect("four bytes")) as usize;
    let mut fields = Vec::new();
    for _ in 0..count {
        let length = u32::from_le_bytes(take(4)?.try_into().expect("four bytes")) as usize;
        fields.push(String::from_utf8_lossy(take(length)?).into_owned());
    }
    Ok((vendor, fields))
}

/// Parse the setup header.
fn parse_setup(
    packet: &[u8],
    channels: usize,
    short: usize,
    long: usize,
) -> Result<Setup, CodecError> {
    if !packet.starts_with(&[5, b'v', b'o', b'r', b'b', b'i', b's']) {
        return Err(CodecError::Format(
            "the third Vorbis packet is not a setup header",
        ));
    }
    let mut reader = BitReader::new(&packet[7..]);
    let codebook_count = reader.read_bits(8)? as usize + 1;
    let mut codebooks = Vec::with_capacity(codebook_count);
    for _ in 0..codebook_count {
        codebooks.push(Codebook::read(&mut reader)?);
    }
    let time_count = reader.read_bits(6)? as usize + 1;
    for _ in 0..time_count {
        if reader.read_bits(16)? != 0 {
            return Err(CodecError::Format("a Vorbis time transform is not zero"));
        }
    }
    let floor_count = reader.read_bits(6)? as usize + 1;
    let mut floors = Vec::with_capacity(floor_count);
    for _ in 0..floor_count {
        let kind = reader.read_bits(16)?;
        match kind {
            0 => floors.push(Floor::Zero(Floor0::read(&mut reader, codebook_count)?)),
            1 => floors.push(Floor::One(Floor1::read(&mut reader, codebook_count)?)),
            _ => return Err(CodecError::Format("a Vorbis floor type is reserved")),
        }
    }
    let residue_count = reader.read_bits(6)? as usize + 1;
    let mut residues = Vec::with_capacity(residue_count);
    for _ in 0..residue_count {
        residues.push(Residue::read(&mut reader, codebook_count)?);
    }
    let mapping_count = reader.read_bits(6)? as usize + 1;
    let mut mappings = Vec::with_capacity(mapping_count);
    for _ in 0..mapping_count {
        let kind = reader.read_bits(16)?;
        if kind != 0 {
            return Err(CodecError::Format("a Vorbis mapping type is not zero"));
        }
        let submaps = if reader.read_bit()? == 1 {
            reader.read_bits(4)? as usize + 1
        } else {
            1
        };
        let coupling = if reader.read_bit()? == 1 {
            let steps = reader.read_bits(8)? as usize + 1;
            let bits = ilog(channels as u32 - 1);
            let mut coupling = Vec::with_capacity(steps);
            for _ in 0..steps {
                let magnitude = reader.read_bits(bits)? as usize;
                let angle = reader.read_bits(bits)? as usize;
                if magnitude == angle || magnitude >= channels || angle >= channels {
                    return Err(CodecError::Format("a Vorbis coupling step is out of range"));
                }
                coupling.push((magnitude, angle));
            }
            coupling
        } else {
            Vec::new()
        };
        if reader.read_bits(2)? != 0 {
            return Err(CodecError::Format(
                "the Vorbis mapping reserved field is not zero",
            ));
        }
        let mux = if submaps > 1 {
            let mut mux = Vec::with_capacity(channels);
            for _ in 0..channels {
                let value = reader.read_bits(4)? as usize;
                if value >= submaps {
                    return Err(CodecError::Format(
                        "a Vorbis channel multiplex is out of range",
                    ));
                }
                mux.push(value);
            }
            mux
        } else {
            vec![0usize; channels]
        };
        let mut floors_for_submap = Vec::with_capacity(submaps);
        let mut residues_for_submap = Vec::with_capacity(submaps);
        for _ in 0..submaps {
            let _time = reader.read_bits(8)?;
            let floor = reader.read_bits(8)? as usize;
            if floor >= floor_count {
                return Err(CodecError::Format("a Vorbis submap floor is out of range"));
            }
            floors_for_submap.push(floor);
            let residue = reader.read_bits(8)? as usize;
            if residue >= residue_count {
                return Err(CodecError::Format(
                    "a Vorbis submap residue is out of range",
                ));
            }
            residues_for_submap.push(residue);
        }
        mappings.push(Mapping {
            submaps,
            mux,
            floors: floors_for_submap,
            residues: residues_for_submap,
            coupling,
        });
    }
    let mode_count = reader.read_bits(6)? as usize + 1;
    let mut modes = Vec::with_capacity(mode_count);
    for _ in 0..mode_count {
        let blockflag = reader.read_bit()? == 1;
        if reader.read_bits(16)? != 0 {
            return Err(CodecError::Format("a Vorbis mode window type is not zero"));
        }
        if reader.read_bits(16)? != 0 {
            return Err(CodecError::Format(
                "a Vorbis mode transform type is not zero",
            ));
        }
        let mapping = reader.read_bits(8)? as usize;
        if mapping >= mapping_count {
            return Err(CodecError::Format("a Vorbis mode mapping is out of range"));
        }
        modes.push(Mode { blockflag, mapping });
    }
    if reader.read_bit()? != 1 {
        return Err(CodecError::Format(
            "the Vorbis setup header has no framing bit",
        ));
    }
    Ok(Setup {
        channels,
        short,
        long,
        codebooks,
        floors,
        residues,
        mappings,
        modes,
    })
}

/// The lapping window of Vorbis I section 4.3.1.
fn build_window(
    short: usize,
    n: usize,
    long: bool,
    previous_long: bool,
    next_long: bool,
) -> Vec<f32> {
    let mut window = vec![0f32; n];
    let (left_start, left_end, left_n) = if long && !previous_long {
        (n / 4 - short / 4, n / 4 + short / 4, short / 2)
    } else {
        (0, n / 2, n / 2)
    };
    let (right_start, right_end, right_n) = if long && !next_long {
        (n * 3 / 4 - short / 4, n * 3 / 4 + short / 4, short / 2)
    } else {
        (n / 2, n, n / 2)
    };
    for (index, slot) in window
        .iter_mut()
        .enumerate()
        .take(left_end)
        .skip(left_start)
    {
        let x = (index - left_start) as f32 + 0.5;
        *slot = ((PI / 2.0) * (PI / 2.0 * x / left_n as f32).sin().powi(2)).sin();
    }
    for slot in window.iter_mut().take(right_start).skip(left_end) {
        *slot = 1.0;
    }
    for (index, slot) in window
        .iter_mut()
        .enumerate()
        .take(right_end)
        .skip(right_start)
    {
        let x = (index - right_start) as f32 + 0.5;
        *slot = ((PI / 2.0) * (PI / 2.0 * x / right_n as f32).sin().powi(2)).cos();
    }
    window
}

/// Fetch a window from the cache, or build it.
fn window_for(
    cache: &mut Vec<(u32, Vec<f32>)>,
    short: usize,
    n: usize,
    long: bool,
    previous_long: bool,
    next_long: bool,
) -> Vec<f32> {
    let flags = u32::from(long) << 2 | u32::from(previous_long) << 1 | u32::from(next_long);
    let key = (n as u32) << 3 | flags;
    if let Some((_, window)) = cache.iter().find(|(cached, _)| *cached == key) {
        return window.clone();
    }
    let window = build_window(short, n, long, previous_long, next_long);
    cache.push((key, window.clone()));
    window
}

/// Inverse MDCT of one spectrum of `n / 2` scalars into `n` samples.
///
/// The transform is the one the specification points to: `n` output samples
/// from `n / 2` spectrum values, with the half-sample offset. The second half
/// of the output is the negated mirror of the first half, so only the first
/// half is summed. The cosine table of a block size is cached.
fn imdct(tables: &mut Vec<(usize, Vec<f32>)>, n: usize, spectrum: &[f32], out: &mut [f32]) {
    let half = n / 2;
    let quarter = half / 2;
    if !tables.iter().any(|(size, _)| *size == n) && half * half <= 4_194_304 {
        let mut table = vec![0f32; half * half];
        let step = std::f64::consts::PI / half as f64;
        for row in 0..half {
            let sample = if row < quarter {
                row
            } else {
                half + row - quarter
            } as f64;
            let offset = (sample + 0.5 + half as f64 / 2.0) * step;
            for column in 0..half {
                table[row * half + column] = (offset * (column as f64 + 0.5)).cos() as f32;
            }
        }
        tables.push((n, table));
    }
    let table = tables
        .iter()
        .find(|(size, _)| *size == n)
        .map(|(_, table)| &table[..]);
    let scale = 1.0f32;
    // Each half of the transform is odd-symmetric about its own centre, so
    // only a quarter of each half is summed. Sample t of the first half is
    // the negation of sample half - 1 - t; sample half + j of the second half
    // equals sample n - 1 - j.
    if let Some(table) = table {
        for row in 0..half {
            let weights = &table[row * half..row * half + half];
            let mut sum = 0f32;
            for (value, &weight) in spectrum.iter().zip(weights) {
                sum += value * weight;
            }
            let sum = sum * scale;
            if row < quarter {
                out[row] = sum;
                out[half - 1 - row] = -sum;
            } else {
                let sample = half + row - quarter;
                out[sample] = sum;
                out[n - 1 - (sample - half)] = sum;
            }
        }
    } else {
        let step = std::f64::consts::PI / half as f64;
        for row in 0..half {
            let sample = if row < quarter {
                row
            } else {
                half + row - quarter
            };
            let offset = (sample as f64 + 0.5 + half as f64 / 2.0) * step;
            let mut sum = 0f64;
            for (column, &value) in spectrum.iter().enumerate() {
                sum += f64::from(value) * (offset * (column as f64 + 0.5)).cos();
            }
            let sum = (sum * f64::from(scale)) as f32;
            if row < quarter {
                out[row] = sum;
                out[half - 1 - row] = -sum;
            } else {
                let sample = half + row - quarter;
                out[sample] = sum;
                out[n - 1 - (sample - half)] = sum;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::imdct;

    #[test]
    #[allow(clippy::needless_range_loop)]
    fn imdct_matches_a_direct_sum() {
        let n = 16usize;
        let half = n / 2;
        let spectrum: Vec<f32> = (0..half).map(|i| ((i * 37) % 11) as f32 - 5.0).collect();
        let mut tables = Vec::new();
        let mut out = vec![0f32; n];
        imdct(&mut tables, n, &spectrum, &mut out);
        for t in 0..n {
            let mut sum = 0f64;
            for (k, &value) in spectrum.iter().enumerate() {
                let angle = std::f64::consts::PI / half as f64
                    * (t as f64 + 0.5 + half as f64 / 2.0)
                    * (k as f64 + 0.5);
                sum += f64::from(value) * angle.cos();
            }
            assert!(
                (f64::from(out[t]) - sum).abs() < 1e-3,
                "t={t} out={} direct={sum}",
                out[t]
            );
        }
    }
}
