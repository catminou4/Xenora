// SPDX-License-Identifier: GPL-3.0-or-later

//! Vorbis I floor type 0: sections 6.2.1 to 6.2.3 of the specification.
//!
//! A floor0 describes a spectral envelope as the frequency response of a
//! line-spectral-pair filter. The setup header declares the LSP order, the
//! sampling rate, the Bark map size, the amplitude resolution, the amplitude
//! offset and the codebooks. A packet sends one amplitude and a chain of VQ
//! vectors whose scalars, after the last-value predictor, are the LSP
//! coefficients. The curve is computed on a Bark axis and returned as a
//! linear-amplitude vector.
//!
//! No known Vorbis encoder after Xiph.Org's beta 4 writes floor 0. The vector
//! in `tests/vorbis_oracle.py` is therefore synthetic and derived from the
//! published equations, not from an encoder.

use std::f64::consts::PI;

use crate::CodecError;
use crate::vorbis::bitreader::{BitReader, ilog};
use crate::vorbis::codebook::Codebook;

/// One floor0 configuration from the setup header.
#[derive(Debug, Clone)]
pub struct Floor0 {
    order: usize,
    rate: u32,
    bark_map_size: usize,
    amplitude_bits: u32,
    amplitude_offset: u32,
    books: Vec<u8>,
}

/// One decoded floor0 packet: the amplitude and the LSP coefficients.
#[derive(Debug, Clone, Default)]
pub struct Floor0Packet {
    /// The packed amplitude, zero when the channel is unused.
    pub amplitude: u64,
    /// The LSP coefficients after the last-value predictor.
    pub coefficients: Vec<f32>,
}

impl Floor0 {
    /// Read one floor0 configuration from the setup header.
    pub fn read(reader: &mut BitReader<'_>, codebooks: usize) -> Result<Self, CodecError> {
        let order = reader.read_bits(8)? as usize;
        let rate = reader.read_bits(16)?;
        let bark_map_size = reader.read_bits(16)? as usize;
        let amplitude_bits = reader.read_bits(6)?;
        let amplitude_offset = reader.read_bits(8)?;
        let number_of_books = reader.read_bits(4)? as usize + 1;
        if rate == 0 || bark_map_size == 0 {
            return Err(CodecError::Format("a Vorbis floor0 field is unusable"));
        }
        let mut books = Vec::with_capacity(number_of_books);
        for _ in 0..number_of_books {
            let book = reader.read_bits(8)?;
            if book as usize >= codebooks {
                return Err(CodecError::Format("a Vorbis floor0 book is out of range"));
            }
            books.push(book as u8);
        }
        Ok(Self {
            order,
            rate,
            bark_map_size,
            amplitude_bits,
            amplitude_offset,
            books,
        })
    }

    /// Decode one packet's floor0 data.
    ///
    /// Returns `Ok(None)` when the amplitude is zero: the channel is unused in
    /// this frame, as section 6.2.2 says.
    pub fn read_packet(
        &self,
        reader: &mut BitReader<'_>,
        books: &[Codebook],
    ) -> Result<Option<Floor0Packet>, CodecError> {
        match self.read_packet_inner(reader, books) {
            Ok(packet) => Ok(packet),
            // Section 6.2.2: an end-of-packet condition makes the channel
            // unused, as if the amplitude had been zero.
            Err(CodecError::Format("the Vorbis packet ended early")) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn read_packet_inner(
        &self,
        reader: &mut BitReader<'_>,
        books: &[Codebook],
    ) -> Result<Option<Floor0Packet>, CodecError> {
        let amplitude = reader.read_bits_u64(self.amplitude_bits)?;
        if amplitude == 0 {
            return Ok(None);
        }
        let book_bits = ilog(self.books.len() as u32);
        let mut coefficients = Vec::with_capacity(self.order);
        let mut last = 0.0f32;
        while coefficients.len() < self.order {
            let book_number = reader.read_bits(book_bits)? as usize;
            let Some(&book) = self.books.get(book_number) else {
                return Err(CodecError::Format(
                    "a Vorbis floor0 book number is out of range",
                ));
            };
            let book = books
                .get(book as usize)
                .ok_or(CodecError::Format("a Vorbis floor0 codebook is missing"))?;
            if !book.has_lookup() {
                return Err(CodecError::Format(
                    "a Vorbis floor0 codebook has no value mapping",
                ));
            }
            let mut vector = vec![0.0f32; book.dimensions()];
            book.read_vector(reader, &mut vector)?;
            for value in &mut vector {
                *value += last;
            }
            last = vector.last().copied().unwrap_or(0.0);
            coefficients.extend_from_slice(&vector);
        }
        Ok(Some(Floor0Packet {
            amplitude,
            coefficients,
        }))
    }

    /// Synthesize the floor curve of one packet into `out`.
    ///
    /// `out` holds the spectrum length, half a block. The map and the LSP
    /// evaluation follow section 6.2.3. The value of a repeated map position is
    /// reused, as the specification's iteration condition allows.
    pub fn synthesise(&self, packet: &Floor0Packet, out: &mut [f32]) {
        let n = out.len();
        if n == 0 {
            return;
        }
        if packet.amplitude == 0 {
            out.fill(0.0);
            return;
        }
        if packet.coefficients.len() < self.order {
            out.fill(0.0);
            return;
        }
        let scale = 2f64.powi(self.amplitude_bits as i32) - 1.0;
        let peak = packet.amplitude as f64 * f64::from(self.amplitude_offset) / scale
            - f64::from(self.amplitude_offset);
        let coefficients: Vec<f64> = packet
            .coefficients
            .iter()
            .take(self.order)
            .map(|&value| f64::from(value))
            .collect();
        let mut previous = usize::MAX;
        let mut value = 0.0f64;
        for (index, slot) in out.iter_mut().enumerate() {
            let map = map_value(self.rate, self.bark_map_size, n, index);
            if map != previous {
                let omega = PI * map as f64 / self.bark_map_size as f64;
                let cosine = omega.cos();
                let (p, q) = if self.order == 0 {
                    ((1.0 - cosine) / 2.0, (1.0 + cosine) / 2.0)
                } else if self.order % 2 == 1 {
                    let mut p = 1.0 - cosine * cosine;
                    let p_count = ((self.order as isize - 3) / 2 + 1).max(0) as usize;
                    for j in 0..p_count {
                        let coefficient = coefficients[2 * j + 1];
                        p *= 4.0 * (coefficient.cos() - cosine).powi(2);
                    }
                    let mut q = 0.25;
                    let q_count = ((self.order as isize - 1) / 2 + 1).max(0) as usize;
                    for j in 0..q_count {
                        let coefficient = coefficients[2 * j];
                        q *= 4.0 * (coefficient.cos() - cosine).powi(2);
                    }
                    (p, q)
                } else {
                    let mut p = (1.0 - cosine) / 2.0;
                    for j in 0..self.order / 2 - 1 {
                        let coefficient = coefficients[2 * j + 1];
                        p *= 4.0 * (coefficient.cos() - cosine).powi(2);
                    }
                    let mut q = (1.0 + cosine) / 2.0;
                    for j in 0..self.order / 2 {
                        let coefficient = coefficients[2 * j];
                        q *= 4.0 * (coefficient.cos() - cosine).powi(2);
                    }
                    (p, q)
                };
                let denominator = (p + q).sqrt();
                value = (0.11512925 * peak / denominator).exp();
                previous = map;
            }
            *slot = value as f32;
        }
    }
}

/// The Bark scale of section 6.2.3.
fn bark(x: f64) -> f64 {
    13.1 * (0.00074 * x).atan() + 2.24 * (0.0000000185 * x * x).atan() + 0.0001 * x
}

/// One map entry: `min(bark_map_size - 1, floor(bark(rate*i/(2n)) * ...))`.
fn map_value(rate: u32, bark_map_size: usize, n: usize, index: usize) -> usize {
    let position = bark(f64::from(rate) * index as f64 / (2.0 * n as f64)) * bark_map_size as f64
        / bark(0.5 * f64::from(rate));
    (position.floor() as usize).min(bark_map_size - 1)
}

#[cfg(test)]
impl Floor0 {
    pub(crate) fn from_parts(
        order: usize,
        rate: u32,
        bark_map_size: usize,
        amplitude_bits: u32,
        amplitude_offset: u32,
        books: Vec<u8>,
    ) -> Self {
        Self {
            order,
            rate,
            bark_map_size,
            amplitude_bits,
            amplitude_offset,
            books,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Floor0;
    use crate::vorbis::bitreader::BitReader;
    use crate::vorbis::codebook::Codebook;

    fn pack(fields: &[(u64, u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut bit = 0usize;
        for &(value, count) in fields {
            for index in 0..count {
                if bit.is_multiple_of(8) {
                    out.push(0);
                }
                if (value >> index) & 1 != 0 {
                    *out.last_mut().unwrap() |= 1 << (bit % 8);
                }
                bit += 1;
            }
        }
        out
    }

    #[test]
    fn header_reads_the_section_6_fields() {
        let bytes = pack(&[
            (5, 8),
            (44_100, 16),
            (128, 16),
            (8, 6),
            (20, 8),
            (0, 4),
            (7, 8),
        ]);
        let floor = Floor0::read(&mut BitReader::new(&bytes), 8).expect("a floor0 header");
        assert_eq!(floor.order, 5);
        assert_eq!(floor.rate, 44_100);
        assert_eq!(floor.bark_map_size, 128);
        assert_eq!(floor.amplitude_bits, 8);
        assert_eq!(floor.amplitude_offset, 20);
        assert_eq!(floor.books, vec![7]);
    }

    #[test]
    fn a_book_outside_the_codebook_list_is_refused() {
        let bytes = pack(&[
            (5, 8),
            (44_100, 16),
            (128, 16),
            (8, 6),
            (20, 8),
            (0, 4),
            (7, 8),
        ]);
        assert!(Floor0::read(&mut BitReader::new(&bytes), 7).is_err());
    }

    #[test]
    fn packet_reads_vq_vectors_and_adds_the_last_value() {
        // Two one-bit codewords; entry 1 is the vector [3, 4].
        let codebook = Codebook::from_parts(2, 2, vec![1, 1], vec![1.0, 2.0, 3.0, 4.0]);
        let floor = Floor0::from_parts(3, 44_100, 128, 2, 10, vec![0]);
        // amplitude 3 (11), book 0 (0), entry 1 (1), book 0 (0), entry 1 (1),
        // least significant bit first.
        let packet = [0b0010_1011];
        let mut reader = BitReader::new(&packet);
        let decoded = floor
            .read_packet(&mut reader, &[codebook])
            .expect("a floor0 packet")
            .expect("a used channel");
        assert_eq!(decoded.amplitude, 3);
        assert_eq!(decoded.coefficients, vec![3.0, 4.0, 7.0, 8.0]);
    }

    #[test]
    fn zero_amplitude_marks_the_channel_unused() {
        let floor = Floor0::from_parts(3, 44_100, 128, 2, 10, vec![0]);
        let packet = [0u8; 4];
        let mut reader = BitReader::new(&packet);
        assert!(
            floor
                .read_packet(&mut reader, &[])
                .expect("a floor0 packet")
                .is_none()
        );
    }

    #[test]
    fn a_truncated_packet_is_unused() {
        let floor = Floor0::from_parts(3, 44_100, 128, 10, 10, vec![0]);
        // The ten-bit amplitude cannot be read from one octet.
        let packet = [0xff];
        let mut reader = BitReader::new(&packet);
        assert!(
            floor
                .read_packet(&mut reader, &[])
                .expect("a truncated floor0 packet")
                .is_none()
        );
    }

    #[test]
    fn an_empty_lookup_is_refused() {
        let codebook = Codebook::from_parts(2, 2, vec![1, 1], Vec::new());
        let floor = Floor0::from_parts(3, 44_100, 128, 2, 10, vec![0]);
        let packet = [0b0010_1011];
        let mut reader = BitReader::new(&packet);
        assert!(floor.read_packet(&mut reader, &[codebook]).is_err());
    }
}
