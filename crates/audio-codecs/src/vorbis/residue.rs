// SPDX-License-Identifier: GPL-3.0-or-later

//! Vorbis I residue coding: section 8 of the specification.
//!
//! A residue stage codes the fine detail of a spectrum. The spectrum of one
//! block is split into partitions of `partition_size` scalars. The first pass
//! sends one classification for each partition of each vector; later passes
//! send the values of the partitions whose class asks for that pass. Three
//! formats only differ in how the values of one partition land in the vector:
//! format 0 interleaves them, format 1 writes them in a row, and format 2
//! codes all channels as one interleaved vector and then deinterleaves it.

use crate::CodecError;
use crate::vorbis::bitreader::BitReader;
use crate::vorbis::codebook::Codebook;

/// One residue configuration.
#[derive(Debug, Clone)]
pub struct Residue {
    kind: u32,
    begin: u32,
    end: u32,
    partition_size: u32,
    classifications: u32,
    classbook: usize,
    cascade: Vec<u8>,
    books: Vec<[i32; 8]>,
}

impl Residue {
    /// Read one residue configuration from the setup header.
    pub fn read(reader: &mut BitReader<'_>, codebooks: usize) -> Result<Self, CodecError> {
        let kind = reader.read_bits(16)?;
        if kind > 2 {
            return Err(CodecError::Unsupported("a Vorbis residue type is reserved"));
        }
        let begin = reader.read_bits(24)?;
        let end = reader.read_bits(24)?;
        let partition_size = reader.read_bits(24)? + 1;
        let classifications = reader.read_bits(6)? + 1;
        let classbook = reader.read_bits(8)? as usize;
        if classbook >= codebooks {
            return Err(CodecError::Format("a residue classbook is out of range"));
        }
        let mut cascade = Vec::with_capacity(classifications as usize);
        for _ in 0..classifications {
            let low = reader.read_bits(3)?;
            let high = if reader.read_bit()? == 1 {
                reader.read_bits(5)?
            } else {
                0
            };
            cascade.push((high * 8 + low) as u8);
        }
        let mut books = Vec::with_capacity(classifications as usize);
        for &mask in &cascade {
            let mut row = [-1i32; 8];
            for (pass, slot) in row.iter_mut().enumerate() {
                if mask & (1 << pass) != 0 {
                    let book = reader.read_bits(8)? as usize;
                    if book >= codebooks {
                        return Err(CodecError::Format("a residue book is out of range"));
                    }
                    *slot = book as i32;
                }
            }
            books.push(row);
        }
        Ok(Self {
            kind,
            begin,
            end,
            partition_size,
            classifications,
            classbook,
            cascade,
            books,
        })
    }

    /// Decode the residue of one submap bundle into `out`.
    ///
    /// `out` holds one vector per channel of the bundle, each `half` scalars
    /// long. Vectors marked in `do_not_decode` are cleared and skipped. An
    /// end-of-packet condition keeps the values decoded so far, as section
    /// 8.6.2 asks.
    pub fn decode(
        &self,
        reader: &mut BitReader<'_>,
        half: usize,
        do_not_decode: &[bool],
        books: &[Codebook],
        out: &mut [Vec<f32>],
    ) -> Result<(), CodecError> {
        for vector in out.iter_mut() {
            vector.fill(0.0);
        }
        if out.is_empty() || out.len() != do_not_decode.len() {
            return Err(CodecError::Format(
                "a residue bundle does not match its channels",
            ));
        }
        let channels = out.len();
        if self.kind == 2 {
            if do_not_decode.iter().all(|&flag| flag) {
                return Ok(());
            }
            let mut interleaved = vec![0f32; half * channels];
            {
                let mut vectors: [&mut [f32]; 1] = [&mut interleaved[..]];
                let skip = [false];
                let _ = self.decode_inner(reader, books, &mut vectors, &skip);
            }
            for index in 0..half {
                for (channel, vector) in out.iter_mut().enumerate() {
                    vector[index] = interleaved[index * channels + channel];
                }
            }
            return Ok(());
        }
        let mut vectors: Vec<&mut [f32]> = out.iter_mut().map(|vector| &mut vector[..]).collect();
        let _ = self.decode_inner(reader, books, &mut vectors, do_not_decode);
        Ok(())
    }

    /// The decode loop shared by all three formats.
    ///
    /// Read errors keep the partial result: the specification calls an
    /// end-of-packet condition here a nominal occurrence.
    fn decode_inner(
        &self,
        reader: &mut BitReader<'_>,
        books: &[Codebook],
        vectors: &mut [&mut [f32]],
        do_not_decode: &[bool],
    ) -> Result<(), CodecError> {
        let capacity = match vectors.first() {
            Some(vector) => vector.len(),
            None => return Ok(()),
        };
        let limit_begin = (self.begin as usize).min(capacity);
        let limit_end = (self.end as usize).min(capacity);
        if limit_end <= limit_begin {
            return Ok(());
        }
        let n_to_read = limit_end - limit_begin;
        let partition_size = self.partition_size as usize;
        let partitions_to_read = n_to_read / partition_size;
        if partitions_to_read == 0 {
            return Ok(());
        }
        let classbook = match books.get(self.classbook) {
            Some(book) => book,
            None => return Err(CodecError::Format("a residue classbook is out of range")),
        };
        let classwords = classbook.dimensions().max(1);
        let channels = vectors.len();
        let mut classes = vec![vec![0u32; partitions_to_read + classwords]; channels];
        for pass in 0..8u8 {
            let mut partition_count = 0usize;
            while partition_count < partitions_to_read {
                if pass == 0 {
                    for (channel, vector_classes) in classes.iter_mut().enumerate() {
                        if do_not_decode[channel] {
                            continue;
                        }
                        let mut value = match classbook.read_entry(reader) {
                            Ok(value) => value,
                            Err(_) => return Ok(()),
                        };
                        for slot in (0..classwords).rev() {
                            if let Some(cell) = vector_classes.get_mut(slot + partition_count) {
                                *cell = value % self.classifications;
                            }
                            value /= self.classifications;
                        }
                    }
                }
                let mut word = 0usize;
                while word < classwords && partition_count < partitions_to_read {
                    for (channel, vector) in vectors.iter_mut().enumerate() {
                        if do_not_decode[channel] {
                            continue;
                        }
                        let class = classes[channel][partition_count] as usize;
                        let book = self.books.get(class).and_then(|row| row.get(pass as usize));
                        let Some(&book) = book else {
                            continue;
                        };
                        if book < 0 {
                            continue;
                        }
                        let Some(codebook) = books.get(book as usize) else {
                            return Err(CodecError::Format("a residue book is out of range"));
                        };
                        if !codebook.has_lookup() {
                            return Err(CodecError::Format("a residue book has no value mapping"));
                        }
                        let offset = limit_begin + partition_count * partition_size;
                        if self
                            .read_partition(reader, codebook, vector, offset)
                            .is_err()
                        {
                            // A short packet ends the residue silently, as
                            // section 8.6.2 asks.
                            return Ok(());
                        }
                    }
                    partition_count += 1;
                    word += 1;
                }
            }
        }
        Ok(())
    }

    /// Decode one partition's values into `target` at `offset`.
    fn read_partition(
        &self,
        reader: &mut BitReader<'_>,
        book: &Codebook,
        target: &mut [f32],
        offset: usize,
    ) -> Result<(), CodecError> {
        let size = self.partition_size as usize;
        let dimensions = book.dimensions();
        if dimensions == 0 {
            return Err(CodecError::Format("a residue book has no dimensions"));
        }
        let mut entry = vec![0f32; dimensions];
        if self.kind == 0 {
            if !size.is_multiple_of(dimensions) {
                return Err(CodecError::Format(
                    "a residue partition does not divide into its book dimensions",
                ));
            }
            let step = size / dimensions;
            for column in 0..step {
                book.read_vector(reader, &mut entry)?;
                for (tap, &value) in entry.iter().enumerate() {
                    if let Some(slot) = target.get_mut(offset + column + tap * step) {
                        *slot += value;
                    }
                }
            }
        } else {
            let mut index = 0usize;
            while index < size {
                book.read_vector(reader, &mut entry)?;
                for &value in &entry {
                    if index >= size {
                        break;
                    }
                    if let Some(slot) = target.get_mut(offset + index) {
                        *slot += value;
                    }
                    index += 1;
                }
            }
        }
        Ok(())
    }

    /// The residue format of this configuration.
    pub fn kind(&self) -> u32 {
        self.kind
    }

    /// The number of coded passes, for tests.
    pub fn passes(&self) -> u32 {
        self.cascade
            .iter()
            .map(|mask| mask.count_ones())
            .max()
            .unwrap_or(0)
    }
}
