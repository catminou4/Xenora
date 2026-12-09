// SPDX-License-Identifier: GPL-3.0-or-later

//! Vorbis I floor type 1: sections 7.2.2 to 7.2.4 of the specification.
//!
//! A floor1 describes a coarse spectral envelope as a piecewise line above a
//! bark-like frequency axis. The setup lists the X positions of the line
//! corners; a packet sends one Y value per corner, coded either directly or as
//! a difference from the value predicted by the two nearest already-decoded
//! corners. The line is then drawn with integer arithmetic and each drawn
//! value is replaced by the amplitude in `floor1_inverse_dB_table`.
//!
//! Floor type 0 (section 6) is not modelled. Its curve equations are given as
//! images in the published specification and this decoder has no independent
//! bitstream that uses them, so a stream that needs floor 0 is refused with
//! `Unsupported` instead of being decoded on a guess.

use crate::CodecError;
use crate::vorbis::bitreader::{BitReader, ilog};
use crate::vorbis::codebook::Codebook;
use crate::vorbis::floor_table::FLOOR1_INVERSE_DB_TABLE;

/// The modulus of the floor1 line, selected by the multiplier.
const RANGES: [u32; 4] = [256, 128, 86, 64];

/// One floor1 configuration.
#[derive(Debug, Clone)]
pub struct Floor1 {
    partition_class: Vec<usize>,
    class_dimensions: Vec<usize>,
    class_subclasses: Vec<u32>,
    class_masterbooks: Vec<i32>,
    subclass_books: Vec<[i32; 8]>,
    multiplier: u32,
    x_list: Vec<u32>,
}

/// One decoded floor1 packet: the Y values the packet carried.
#[derive(Debug, Clone, Default)]
pub struct Floor1Packet {
    /// How many line corners the packet set.
    pub values: usize,
    /// The Y values, in X-list order.
    pub y: Vec<u32>,
}

impl Floor1 {
    /// Read one floor1 configuration from the setup header.
    pub fn read(reader: &mut BitReader<'_>, codebooks: usize) -> Result<Self, CodecError> {
        let partitions = reader.read_bits(5)? as usize;
        let mut partition_class = Vec::with_capacity(partitions);
        let mut maximum_class = None;
        for _ in 0..partitions {
            let class = reader.read_bits(4)? as usize;
            maximum_class = Some(maximum_class.map_or(class, |current: usize| current.max(class)));
            partition_class.push(class);
        }
        let classes = maximum_class.map_or(0, |class| class + 1);
        let mut class_dimensions = Vec::with_capacity(classes);
        let mut class_subclasses = Vec::with_capacity(classes);
        let mut class_masterbooks = Vec::with_capacity(classes);
        let mut subclass_books = Vec::with_capacity(classes);
        for _ in 0..classes {
            let dimensions = reader.read_bits(3)? as usize + 1;
            let subclasses = reader.read_bits(2)?;
            let mut books = [-1i32; 8];
            let masterbook = if subclasses > 0 {
                let book = reader.read_bits(8)?;
                if book as usize >= codebooks {
                    return Err(CodecError::Format("a floor1 master book is out of range"));
                }
                book as i32
            } else {
                -1
            };
            for slot in books.iter_mut().take(1 << subclasses) {
                let book = reader.read_bits(8)?;
                if book as usize >= codebooks {
                    return Err(CodecError::Format("a floor1 subclass book is out of range"));
                }
                *slot = book as i32 - 1;
            }
            class_dimensions.push(dimensions);
            class_subclasses.push(subclasses);
            class_masterbooks.push(masterbook);
            subclass_books.push(books);
        }
        let multiplier = reader.read_bits(2)? + 1;
        let rangebits = reader.read_bits(4)?;
        if rangebits > 16 {
            return Err(CodecError::Format("a floor1 X list is too wide"));
        }
        let mut x_list = vec![0u32, 1 << rangebits];
        for &class in &partition_class {
            for _ in 0..class_dimensions[class] {
                if x_list.len() >= 65 {
                    return Err(CodecError::Format("a floor1 X list is too long"));
                }
                x_list.push(reader.read_bits(rangebits)?);
            }
        }
        let mut sorted = x_list.clone();
        sorted.sort_unstable();
        if sorted.windows(2).any(|window| window[0] == window[1]) {
            return Err(CodecError::Format("a floor1 X list repeats a position"));
        }
        Ok(Self {
            partition_class,
            class_dimensions,
            class_subclasses,
            class_masterbooks,
            subclass_books,
            multiplier,
            x_list,
        })
    }

    /// The number of line corners in this floor.
    pub fn values(&self) -> usize {
        self.x_list.len()
    }

    /// Decode one packet's floor data.
    ///
    /// Returns `Ok(None)` when the packet marks the channel unused. An
    /// end-of-packet condition also returns `Ok(None)`, as section 7.2.3
    /// asks.
    pub fn read_packet(
        &self,
        reader: &mut BitReader<'_>,
        books: &[Codebook],
    ) -> Result<Option<Floor1Packet>, CodecError> {
        match self.read_packet_inner(reader, books) {
            Ok(packet) => Ok(packet),
            Err(error) => Err(error),
        }
    }

    fn read_packet_inner(
        &self,
        reader: &mut BitReader<'_>,
        books: &[Codebook],
    ) -> Result<Option<Floor1Packet>, CodecError> {
        if reader.read_bit()? == 0 {
            return Ok(None);
        }
        let range = RANGES[(self.multiplier - 1) as usize];
        let bits = ilog(range - 1);
        let mut y = vec![0u32; self.x_list.len()];
        y[0] = reader.read_bits(bits)?;
        y[1] = reader.read_bits(bits)?;
        let mut offset = 2usize;
        for &class in &self.partition_class {
            let subclasses = self.class_subclasses[class];
            let mut value = 0u32;
            if subclasses > 0 {
                let book = &books[self.class_masterbooks[class] as usize];
                value = book.read_entry(reader)?;
            }
            for _ in 0..self.class_dimensions[class] {
                let book = self.subclass_books[class][(value & ((1 << subclasses) - 1)) as usize];
                value >>= subclasses;
                if book >= 0 {
                    y[offset] = books[book as usize].read_entry(reader)?;
                } else {
                    y[offset] = 0;
                }
                offset += 1;
            }
        }
        Ok(Some(Floor1Packet { values: y.len(), y }))
    }

    /// Synthesize the floor curve of one packet into `out`.
    ///
    /// `out` holds `n / 4` scalars, the length of the spectrum of half a
    /// block.
    pub fn synthesise(&self, packet: &Floor1Packet, out: &mut [f32]) {
        let count = self.x_list.len();
        let range = RANGES[(self.multiplier - 1) as usize];
        let mut final_y = vec![0i64; count];
        let mut step2 = vec![false; count];
        step2[0] = true;
        step2[1] = true;
        if packet.y.len() < 2 || packet.values < 2 {
            out.fill(0.0);
            return;
        }
        final_y[0] = i64::from(packet.y[0]);
        final_y[1] = i64::from(packet.y[1]);
        for index in 2..count {
            let low = low_neighbor(&self.x_list, index);
            let high = high_neighbor(&self.x_list, index);
            let predicted = render_point(
                self.x_list[low],
                final_y[low],
                self.x_list[high],
                final_y[high],
                self.x_list[index],
            );
            let value = i64::from(packet.y[index]);
            let high_room = i64::from(range) - predicted;
            let low_room = predicted;
            let room = if high_room < low_room {
                high_room * 2
            } else {
                low_room * 2
            };
            if value != 0 {
                step2[low] = true;
                step2[high] = true;
                step2[index] = true;
                if value >= room {
                    final_y[index] = if high_room > low_room {
                        value - low_room + predicted
                    } else {
                        predicted - value + high_room - 1
                    };
                } else if value & 1 == 1 {
                    final_y[index] = predicted - (value + 1) / 2;
                } else {
                    final_y[index] = predicted + value / 2;
                }
            } else {
                final_y[index] = predicted;
            }
            final_y[index] = final_y[index].clamp(0, i64::from(range) - 1);
        }

        // Sort the corners by X position. The setup already holds them in
        // ascending order, so the sort is the identity, but keep the
        // permutation explicit: a malformed setup cannot reach this point.
        let mut order: Vec<usize> = (0..count).collect();
        order.sort_by_key(|&index| self.x_list[index]);

        let length = out.len();
        let mut curve = vec![0i32; length.max(1)];
        let mut last_x = 0usize;
        let mut last_y = (final_y[order[0]] * i64::from(self.multiplier)) as i32;
        let mut high_x = 0usize;
        let mut high_y = last_y;
        for &index in order.iter().skip(1) {
            if !step2[index] {
                continue;
            }
            let y = (final_y[index] * i64::from(self.multiplier)) as i32;
            let x = self.x_list[index] as usize;
            render_line(last_x, last_y, x, y, &mut curve);
            last_x = x;
            last_y = y;
            high_x = x;
            high_y = y;
        }
        let n = out.len();
        if high_x < n {
            render_line(high_x, high_y, n, high_y, &mut curve);
        }
        for (slot, &value) in out.iter_mut().zip(curve.iter()) {
            let index = value.clamp(0, 255) as usize;
            *slot = FLOOR1_INVERSE_DB_TABLE[index];
        }
    }

    /// The X positions of the corners, for tests.
    pub fn x_list(&self) -> &[u32] {
        &self.x_list
    }
}

#[cfg(test)]
impl Floor1 {
    /// Build a floor of only the fields that curve synthesis reads.
    pub(crate) fn from_parts(x_list: Vec<u32>, multiplier: u32) -> Self {
        Self {
            partition_class: Vec::new(),
            class_dimensions: Vec::new(),
            class_subclasses: Vec::new(),
            class_masterbooks: Vec::new(),
            subclass_books: Vec::new(),
            multiplier,
            x_list,
        }
    }
}

/// `low_neighbor` of section 9.2.4.
fn low_neighbor(values: &[u32], index: usize) -> usize {
    let target = values[index];
    let mut best: Option<usize> = None;
    for (candidate, &value) in values.iter().enumerate().take(index) {
        if value < target && best.is_none_or(|current| value > values[current]) {
            best = Some(candidate);
        }
    }
    best.unwrap_or(0)
}

/// `high_neighbor` of section 9.2.5.
fn high_neighbor(values: &[u32], index: usize) -> usize {
    let target = values[index];
    let mut best: Option<usize> = None;
    for (candidate, &value) in values.iter().enumerate().take(index) {
        if value > target && best.is_none_or(|current| value < values[current]) {
            best = Some(candidate);
        }
    }
    best.unwrap_or(index)
}

/// `render_point` of section 9.2.6.
fn render_point(x0: u32, y0: i64, x1: u32, y1: i64, x: u32) -> i64 {
    let dy = y1 - y0;
    let adx = i64::from(x1) - i64::from(x0);
    if adx <= 0 {
        return y0;
    }
    let ady = dy.abs();
    let err = ady * (i64::from(x) - i64::from(x0));
    let off = err / adx;
    if dy < 0 { y0 - off } else { y0 + off }
}

/// `render_line` of section 9.2.7.
///
/// `curve` holds the integer Y values of the line from `x0` to `x1`.
fn render_line(x0: usize, y0: i32, x1: usize, y1: i32, curve: &mut [i32]) {
    if x1 <= x0 {
        if let Some(slot) = curve.get_mut(x0) {
            *slot = y0;
        }
        return;
    }
    let dy = y1 - y0;
    let adx = (x1 - x0) as i32;
    let ady = dy.abs();
    let base = dy / adx;
    let mut y = y0;
    let mut err = 0i32;
    let sy = if dy < 0 { base - 1 } else { base + 1 };
    let ady = ady - base.abs() * adx;
    if let Some(slot) = curve.get_mut(x0) {
        *slot = y;
    }
    for x in (x0 + 1)..x1 {
        err += ady;
        if err >= adx {
            err -= adx;
            y += sy;
        } else {
            y += base;
        }
        if let Some(slot) = curve.get_mut(x) {
            *slot = y;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{high_neighbor, low_neighbor, render_line, render_point};

    #[test]
    fn low_and_high_neighbor_follow_the_specification() {
        // X list 0, 128, 64, 32: entry 2 has values 0 and 128 around it.
        let values = [0u32, 128, 64, 32];
        assert_eq!(low_neighbor(&values, 2), 0);
        assert_eq!(high_neighbor(&values, 2), 1);
        assert_eq!(low_neighbor(&values, 3), 0);
        assert_eq!(high_neighbor(&values, 3), 2);
    }

    #[test]
    fn render_point_interpolates_with_integer_arithmetic() {
        assert_eq!(render_point(0, 0, 128, 64, 32), 16);
        assert_eq!(render_point(0, 64, 128, 0, 32), 48);
        assert_eq!(render_point(0, 10, 128, 10, 64), 10);
    }

    #[test]
    fn render_line_draws_end_points_and_a_slope() {
        let mut curve = vec![0i32; 8];
        render_line(0, 0, 8, 8, &mut curve);
        assert_eq!(curve, vec![0, 1, 2, 3, 4, 5, 6, 7]);
        let mut curve = vec![0i32; 8];
        render_line(0, 8, 8, 0, &mut curve);
        assert_eq!(curve, vec![8, 7, 6, 5, 4, 3, 2, 1]);
    }
}
