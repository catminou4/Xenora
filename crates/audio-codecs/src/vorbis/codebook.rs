// SPDX-License-Identifier: GPL-3.0-or-later

//! Vorbis I codebooks: section 3 of the specification.
//!
//! A codebook is a Huffman decision tree that returns an entry number, plus
//! an optional vector lookup table that maps an entry number to a vector of
//! floating point values. Vorbis uses the entry number alone when a codebook
//! appears in "scalar context" (a floor1 Y value, a residue class) and the
//! lookup vector when it appears in "vector context" (a residue partition, a
//! floor0 coefficient block).
//!
//! Codeword lengths are read in one of two ways: an ordered list, which
//! groups entries of one length, or a per-entry list that may mark entries
//! unused. Codes are then assigned in canonical order, the lowest available
//! code to the earliest entry of each length.

use crate::CodecError;
use crate::vorbis::bitreader::{BitReader, ilog};

/// The largest entry count this decoder accepts.
const MAX_ENTRIES: u32 = 1 << 20;

/// The largest VQ lookup table this decoder accepts, in scalars.
const MAX_LOOKUP_SCALARS: usize = 1 << 22;

/// The 24-bit pattern that opens every codebook.
const CODEBOOK_SYNC: u32 = 0x0056_4342;

/// A Huffman decision tree plus an optional vector lookup table.
#[derive(Debug, Clone)]
pub struct Codebook {
    dimensions: usize,
    entries: u32,
    lengths: Vec<u8>,
    nodes: Vec<[i32; 2]>,
    single: Option<u32>,
    lookup: Option<Lookup>,
}

/// The unpacked vector lookup table of a codebook.
#[derive(Debug, Clone)]
struct Lookup {
    data: Vec<f32>,
}

impl Codebook {
    /// Read one codebook from the setup header.
    pub fn read(reader: &mut BitReader<'_>) -> Result<Self, CodecError> {
        if reader.read_bits(24)? != CODEBOOK_SYNC {
            return Err(CodecError::Format("a Vorbis codebook has no sync pattern"));
        }
        let dimensions = reader.read_bits(16)? as usize;
        if dimensions == 0 {
            return Err(CodecError::Format("a Vorbis codebook has no dimensions"));
        }
        let entries = reader.read_bits(24)?;
        if entries == 0 || entries > MAX_ENTRIES {
            return Err(CodecError::Format(
                "a Vorbis codebook has an unusable entry count",
            ));
        }
        let ordered = reader.read_bit()? == 1;
        let lengths = if ordered {
            read_ordered_lengths(reader, entries)?
        } else {
            read_plain_lengths(reader, entries)?
        };
        let lookup = read_lookup(reader, entries, dimensions)?;
        let (nodes, single) = build_tree(&lengths)?;
        Ok(Self {
            dimensions,
            entries,
            lengths,
            nodes,
            single,
            lookup,
        })
    }

    /// The number of scalars in one lookup vector.
    pub fn dimensions(&self) -> usize {
        self.dimensions
    }

    /// The number of entries the codebook declares.
    pub fn entries(&self) -> u32 {
        self.entries
    }

    /// The codeword length of one entry, or zero when the entry is unused.
    pub fn length(&self, entry: u32) -> u8 {
        self.lengths.get(entry as usize).copied().unwrap_or(0)
    }

    /// True when the codebook can return a lookup vector.
    pub fn has_lookup(&self) -> bool {
        self.lookup.is_some()
    }

    /// Read an entry number from the packet.
    pub fn read_entry(&self, reader: &mut BitReader<'_>) -> Result<u32, CodecError> {
        if let Some(single) = self.single {
            // A single-entry codebook always returns its entry and consumes
            // one bit, whichever value that bit has.
            let _ = reader.read_bit()?;
            return Ok(single);
        }
        let mut node = 0usize;
        loop {
            let bit = reader.read_bit()? as usize;
            let next = self.nodes[node][bit];
            if next < -1 {
                return Ok((-next - 2) as u32);
            }
            if next == -1 {
                return Err(CodecError::Format(
                    "a Vorbis codeword does not exist in its codebook",
                ));
            }
            node = next as usize;
        }
    }

    /// Read an entry number and write its lookup vector into `out`.
    ///
    /// `out` must hold at least `dimensions()` scalars.
    pub fn read_vector(
        &self,
        reader: &mut BitReader<'_>,
        out: &mut [f32],
    ) -> Result<(), CodecError> {
        let entry = self.read_entry(reader)?;
        self.entry_vector(entry, out)
    }

    /// Copy the lookup vector of `entry` into `out`.
    pub fn entry_vector(&self, entry: u32, out: &mut [f32]) -> Result<(), CodecError> {
        let lookup = self
            .lookup
            .as_ref()
            .ok_or(CodecError::Format("a Vorbis codebook has no value mapping"))?;
        let start = entry as usize * self.dimensions;
        let end = start + self.dimensions;
        let data = lookup.data.get(start..end).ok_or(CodecError::Format(
            "a Vorbis codebook entry is out of range",
        ))?;
        let out = out
            .get_mut(..self.dimensions)
            .ok_or(CodecError::Format("a Vorbis value vector is too short"))?;
        out.copy_from_slice(data);
        Ok(())
    }
}

/// Read the per-entry codeword lengths of an unordered codebook.
fn read_plain_lengths(reader: &mut BitReader<'_>, entries: u32) -> Result<Vec<u8>, CodecError> {
    let sparse = reader.read_bit()? == 1;
    let mut lengths = Vec::with_capacity(entries as usize);
    for _ in 0..entries {
        if sparse {
            if reader.read_bit()? == 1 {
                lengths.push((reader.read_bits(5)? + 1) as u8);
            } else {
                lengths.push(0);
            }
        } else {
            lengths.push((reader.read_bits(5)? + 1) as u8);
        }
    }
    Ok(lengths)
}

/// Read the grouped codeword lengths of a length-ordered codebook.
fn read_ordered_lengths(reader: &mut BitReader<'_>, entries: u32) -> Result<Vec<u8>, CodecError> {
    let mut lengths = vec![0u8; entries as usize];
    let mut entry = 0u32;
    let mut length = reader.read_bits(5)? + 1;
    while entry < entries {
        let number = reader.read_bits(ilog(entries - entry))?;
        let end = entry
            .checked_add(number)
            .ok_or(CodecError::Format("a Vorbis codebook length run overflows"))?;
        if end > entries {
            return Err(CodecError::Format("a Vorbis codebook length run overflows"));
        }
        if length > 32 {
            return Err(CodecError::Format(
                "a Vorbis codeword is longer than 32 bits",
            ));
        }
        for slot in &mut lengths[entry as usize..end as usize] {
            *slot = length as u8;
        }
        entry = end;
        length += 1;
    }
    Ok(lengths)
}

/// Read the optional vector lookup table of a codebook.
fn read_lookup(
    reader: &mut BitReader<'_>,
    entries: u32,
    dimensions: usize,
) -> Result<Option<Lookup>, CodecError> {
    let kind = reader.read_bits(4)?;
    if kind == 0 {
        return Ok(None);
    }
    if kind > 2 {
        return Err(CodecError::Unsupported(
            "a Vorbis codebook lookup type is reserved",
        ));
    }
    let minimum = float32_unpack(reader.read_bits(32)?);
    let delta = float32_unpack(reader.read_bits(32)?);
    let value_bits = reader.read_bits(4)? + 1;
    let sequence_p = reader.read_bit()? == 1;
    let lookup_values = if kind == 1 {
        lookup1_values(entries, dimensions)?
    } else {
        entries
            .checked_mul(dimensions as u32)
            .ok_or(CodecError::Format(
                "a Vorbis codebook lookup table is too large",
            ))?
    };
    let scalar_count = if kind == 1 {
        entries as usize * dimensions
    } else {
        lookup_values as usize
    };
    if scalar_count > MAX_LOOKUP_SCALARS {
        return Err(CodecError::Unsupported(
            "a Vorbis codebook lookup table is too large",
        ));
    }
    let count = lookup_values as usize;
    let mut multiplicands = Vec::with_capacity(count);
    for _ in 0..count {
        multiplicands.push(reader.read_bits(value_bits)?);
    }
    let mut data = Vec::with_capacity(scalar_count);
    if kind == 1 {
        for entry in 0..entries {
            let mut last = 0.0f32;
            let mut divisor = 1u32;
            for _ in 0..dimensions {
                let index = (entry / divisor) % lookup_values;
                let value = multiplicands[index as usize] as f32 * delta + minimum + last;
                data.push(value);
                if sequence_p {
                    last = value;
                }
                divisor = divisor
                    .checked_mul(lookup_values)
                    .ok_or(CodecError::Format(
                        "a Vorbis codebook lookup index overflows",
                    ))?;
            }
        }
    } else {
        for entry in 0..entries {
            let base = entry as usize * dimensions;
            let mut last = 0.0f32;
            for tap in 0..dimensions {
                let value = multiplicands[base + tap] as f32 * delta + minimum + last;
                data.push(value);
                if sequence_p {
                    last = value;
                }
            }
        }
    }
    Ok(Some(Lookup { data }))
}

/// `float32_unpack` of Vorbis I section 9.2.2.
fn float32_unpack(value: u32) -> f32 {
    let mantissa = (value & 0x001f_ffff) as i32;
    let sign = value & 0x8000_0000;
    let exponent = (value & 0x7fe0_0000) >> 21;
    let mantissa = if sign != 0 { -mantissa } else { mantissa };
    mantissa as f32 * (exponent as f32 - 788.0).exp2()
}

/// `lookup1_values` of Vorbis I section 9.2.3: the largest number whose
/// `dimensions` power does not exceed `entries`.
fn lookup1_values(entries: u32, dimensions: usize) -> Result<u32, CodecError> {
    if dimensions == 0 {
        return Err(CodecError::Format("a Vorbis lookup has no dimensions"));
    }
    let mut value = 1u64;
    loop {
        let next = value + 1;
        let mut power = 1u64;
        let mut overflow = false;
        for _ in 0..dimensions {
            power = match power.checked_mul(next) {
                Some(power) => power,
                None => {
                    overflow = true;
                    break;
                }
            };
            if power > u64::from(entries) {
                break;
            }
        }
        if overflow || power > u64::from(entries) {
            return Ok(value as u32);
        }
        value = next;
    }
}

/// Build the canonical decision tree of a codeword length list.
fn build_tree(lengths: &[u8]) -> Result<(Vec<[i32; 2]>, Option<u32>), CodecError> {
    let mut used = 0usize;
    let mut only = 0u32;
    for (entry, &length) in lengths.iter().enumerate() {
        if length != 0 {
            used += 1;
            only = entry as u32;
        }
    }
    if used == 0 {
        return Err(CodecError::Format("a Vorbis codebook has no codewords"));
    }
    if used == 1 {
        if lengths[only as usize] != 1 {
            return Err(CodecError::Format(
                "a one-entry Vorbis codebook does not use a one-bit codeword",
            ));
        }
        return Ok((vec![[-1, -1]], Some(only)));
    }
    for &length in lengths {
        if length > 32 {
            return Err(CodecError::Format(
                "a Vorbis codeword is longer than 32 bits",
            ));
        }
    }
    // Section 3.2.1: each used entry is assigned, in entry order, the lowest
    // binary codeword of its length that neither extends nor prefixes a
    // codeword already assigned. This is not the length-sorted canonical
    // assignment: the example of the section gives entry 5 the codeword 10
    // after the four-bit codewords 0100 to 0111 were placed.
    let mut nodes: Vec<[i32; 2]> = vec![[-1, -1]];
    for (entry, &length) in lengths.iter().enumerate() {
        if length == 0 {
            continue;
        }
        if !insert_lowest(&mut nodes, 0, 0, length, entry as i32) {
            return Err(CodecError::Format(
                "a Vorbis codebook has no room for one of its codewords",
            ));
        }
    }
    Ok((nodes, None))
}

/// Place one codeword at the lowest still-free position of its length.
fn insert_lowest(
    nodes: &mut Vec<[i32; 2]>,
    node: usize,
    depth: u8,
    length: u8,
    entry: i32,
) -> bool {
    if depth >= length {
        return false;
    }
    for bit in 0..2usize {
        let child = nodes[node][bit];
        if child == -1 {
            if depth + 1 == length {
                nodes[node][bit] = -(entry) - 2;
                return true;
            }
            nodes.push([-1, -1]);
            let index = (nodes.len() - 1) as i32;
            nodes[node][bit] = index;
            if insert_lowest(nodes, index as usize, depth + 1, length, entry) {
                return true;
            }
            nodes[node][bit] = -1;
            nodes.pop();
        } else if child < -1 {
            // A shorter codeword already owns this branch.
            continue;
        } else if insert_lowest(nodes, child as usize, depth + 1, length, entry) {
            return true;
        }
    }
    false
}

#[cfg(test)]
impl Codebook {
    /// Build a codebook with an explicit value table for a unit test.
    pub(crate) fn from_parts(
        dimensions: usize,
        entries: u32,
        lengths: Vec<u8>,
        data: Vec<f32>,
    ) -> Self {
        let (nodes, single) = build_tree(&lengths).expect("a test codebook tree");
        Self {
            dimensions,
            entries,
            lengths,
            nodes,
            single,
            lookup: Some(Lookup { data }),
        }
    }

    /// The codeword assigned to every entry of a length list.
    pub(crate) fn canonical_codes(lengths: &[u8]) -> Result<Vec<u32>, CodecError> {
        let (nodes, single) = build_tree(lengths)?;
        if let Some(single) = single {
            let mut codes = vec![0u32; lengths.len()];
            codes[single as usize] = 0;
            return Ok(codes);
        }
        let mut codes = vec![0u32; lengths.len()];
        let mut stack = vec![(0usize, 0u32, 0u32)];
        while let Some((node, code, depth)) = stack.pop() {
            for bit in 0..2u32 {
                let child = nodes[node][bit as usize];
                let next = (code << 1) | bit;
                if child < -1 {
                    let entry = (-child - 2) as usize;
                    codes[entry] = next;
                } else if child >= 0 {
                    let _ = depth;
                    stack.push((child as usize, next, depth + 1));
                }
            }
        }
        Ok(codes)
    }
}

#[cfg(test)]
mod tests {
    use super::{build_tree, float32_unpack, lookup1_values};

    #[test]
    fn canonical_codes_follow_the_specification_example() {
        // Section 3.2.1: lengths 2, 4, 4, 4, 4, 2, 3, 3.
        let lengths = [2u8, 4, 4, 4, 4, 2, 3, 3];
        let (nodes, single) = build_tree(&lengths).expect("tree");
        assert!(single.is_none());
        assert!(!nodes.is_empty());
        // Entry 0 has codeword 00, entry 6 has 110 and entry 7 has 111.
        let codes = [0b00u32, 0b0100, 0b0101, 0b0110, 0b0111, 0b10, 0b110, 0b111];
        for (entry, &code) in codes.iter().enumerate() {
            let mut node = 0usize;
            let length = lengths[entry];
            for shift in (0..length).rev() {
                let bit = ((code >> shift) & 1) as usize;
                let child = nodes[node][bit];
                if shift == 0 {
                    assert_eq!(child, -(entry as i32) - 2);
                } else {
                    node = child as usize;
                }
            }
        }
    }

    #[test]
    fn an_impossible_length_list_is_refused() {
        assert!(build_tree(&[1, 1, 2]).is_err());
        assert!(build_tree(&[2, 2, 2, 2, 2]).is_err());
    }

    #[test]
    fn lookup1_values_matches_the_definition() {
        assert_eq!(lookup1_values(8, 1).expect("values"), 8);
        assert_eq!(lookup1_values(8, 2).expect("values"), 2);
        assert_eq!(lookup1_values(27, 3).expect("values"), 3);
        assert_eq!(lookup1_values(26, 3).expect("values"), 2);
    }

    #[test]
    fn float32_unpack_reads_the_packed_fields() {
        assert_eq!(float32_unpack(0), 0.0);
        // Mantissa 1 with exponent 788 is exactly 1.0.
        assert_eq!(float32_unpack(788 << 21 | 1), 1.0);
        // The sign bit negates the mantissa.
        assert_eq!(float32_unpack(0x8000_0000 | 788 << 21 | 1), -1.0);
    }
}
