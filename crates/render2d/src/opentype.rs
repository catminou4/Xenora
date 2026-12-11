// SPDX-License-Identifier: GPL-3.0-or-later

//! OpenType common layout tables and horizontal shaping lookups, versions
//! 1.0/1.1, from the public OpenType Layout specification. Default language
//! systems and the liga, clig, kern and required features are supported.

use crate::ttf::FontError;
use std::collections::{BTreeMap, BTreeSet};

type Tag = [u8; 4];
type Result<T> = std::result::Result<T, FontError>;
const BAD: FontError = FontError::Malformed("OpenType layout");
const MAX_RECORDS: usize = 8192;
const MAX_LOOKUPS: usize = 128;
const MAX_SUBTABLES: usize = 256;
const MAX_LIGATURES_PER_SET: usize = 128;
type Ligature = (Vec<u16>, u16);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Adjustment {
    pub x: i32,
    pub y: i32,
    pub advance: i32,
}
impl Adjustment {
    fn add(&mut self, other: Self) {
        self.x += other.x;
        self.y += other.y;
        self.advance += other.advance;
    }
}

#[derive(Default)]
pub(crate) struct Layout {
    scripts: BTreeMap<Tag, Vec<usize>>,
    lookups: Vec<Vec<Lookup>>,
}

enum Lookup {
    SingleSub(BTreeMap<u16, u16>),
    Ligature(BTreeMap<u16, Vec<Ligature>>),
    SinglePos(BTreeMap<u16, Adjustment>),
    Pair {
        values: BTreeMap<(u16, u16), (Adjustment, Adjustment)>,
        consume_second: bool,
    },
    Classes {
        coverage: BTreeSet<u16>,
        left: BTreeMap<u16, usize>,
        right: BTreeMap<u16, usize>,
        cols: usize,
        values: Vec<(Adjustment, Adjustment)>,
        consume_second: bool,
    },
    Unsupported,
}

struct Table<'a> {
    data: &'a [u8],
    budget: usize,
    glyphs: u16,
}
impl Table<'_> {
    fn u(&self, at: usize) -> Result<usize> {
        Ok(u16::from_be_bytes(
            self.data
                .get(at..at + 2)
                .ok_or(BAD)?
                .try_into()
                .map_err(|_| BAD)?,
        ) as usize)
    }
    fn glyph(&self, at: usize) -> Result<u16> {
        let g = self.u(at)? as u16;
        if g >= self.glyphs {
            return Err(BAD);
        }
        Ok(g)
    }
    fn tag(&self, at: usize) -> Result<Tag> {
        self.data
            .get(at..at + 4)
            .ok_or(BAD)?
            .try_into()
            .map_err(|_| BAD)
    }
    fn offset(&self, base: usize, at: usize, minimum: usize) -> Result<usize> {
        let offset = self.u(at)?;
        if offset < minimum || base + offset >= self.data.len() {
            return Err(BAD);
        }
        Ok(base + offset)
    }
    fn count(&mut self, at: usize, width: usize) -> Result<usize> {
        let n = self.u(at)?;
        if n > MAX_RECORDS || at + 2 + n * width > self.data.len() {
            return Err(BAD);
        }
        self.consume(n)?;
        Ok(n)
    }
    fn consume(&mut self, n: usize) -> Result<()> {
        self.budget = self.budget.checked_sub(n).ok_or(BAD)?;
        Ok(())
    }
    fn coverage(&mut self, at: usize) -> Result<Vec<u16>> {
        let mut out = Vec::new();
        match self.u(at)? {
            1 => {
                let n = self.count(at + 2, 2)?;
                for i in 0..n {
                    out.push(self.glyph(at + 4 + i * 2)?);
                }
            }
            2 => {
                let n = self.count(at + 2, 6)?;
                for i in 0..n {
                    let p = at + 4 + i * 6;
                    let start = self.glyph(p)?;
                    let end = self.glyph(p + 2)?;
                    if end < start || self.u(p + 4)? != out.len() {
                        return Err(BAD);
                    }
                    self.consume((end - start) as usize + 1)?;
                    out.extend(start..=end);
                }
            }
            _ => return Err(BAD),
        }
        if out.windows(2).any(|w| w[0] >= w[1]) {
            return Err(BAD);
        }
        Ok(out)
    }
    fn classes(&mut self, at: usize, limit: usize) -> Result<BTreeMap<u16, usize>> {
        let mut out = BTreeMap::new();
        match self.u(at)? {
            1 => {
                let start = self.glyph(at + 2)? as usize;
                let n = self.count(at + 4, 2)?;
                if start + n > self.glyphs as usize {
                    return Err(BAD);
                }
                for i in 0..n {
                    let class = self.u(at + 6 + i * 2)?;
                    if class >= limit {
                        return Err(BAD);
                    }
                    out.insert((start + i) as u16, class);
                }
            }
            2 => {
                let n = self.count(at + 2, 6)?;
                for i in 0..n {
                    let pos = at + 4 + i * 6;
                    let start = self.glyph(pos)?;
                    let end = self.glyph(pos + 2)?;
                    let class = self.u(pos + 4)?;
                    if end < start || class >= limit {
                        return Err(BAD);
                    }
                    self.consume((end - start) as usize + 1)?;
                    for g in start..=end {
                        if out.insert(g, class).is_some() {
                            return Err(BAD);
                        }
                    }
                }
            }
            _ => return Err(BAD),
        }
        Ok(out)
    }
    fn value(&self, cursor: &mut usize, format: usize) -> Result<Adjustment> {
        if format & !0xff != 0 {
            return Err(BAD);
        }
        let mut value = Adjustment::default();
        for bit in 0..8 {
            if format & (1 << bit) == 0 {
                continue;
            }
            let field = self.u(*cursor)? as i16 as i32;
            *cursor += 2;
            match bit {
                0 => value.x = field,
                1 => value.y = field,
                2 => value.advance = field,
                // Vertical advance and device/variation corrections are
                // outside horizontal, unhinted design-unit positioning.
                _ => {}
            }
        }
        Ok(value)
    }
    fn lookup(&mut self, at: usize, kind: usize, sub: bool) -> Result<Lookup> {
        if !matches!(kind, 1 | 4) && sub || !matches!(kind, 1 | 2) && !sub {
            return Ok(Lookup::Unsupported);
        }
        let format = self.u(at)?;
        let cov_at = self.offset(at, at + 2, 4)?;
        let cov = self.coverage(cov_at)?;
        if sub && kind == 1 {
            let mut map = BTreeMap::new();
            match format {
                1 => {
                    let delta = self.u(at + 4)? as u16;
                    for glyph in cov {
                        let new = glyph.wrapping_add(delta);
                        if new >= self.glyphs {
                            return Err(BAD);
                        }
                        map.insert(glyph, new);
                    }
                }
                2 => {
                    let n = self.count(at + 4, 2)?;
                    if n != cov.len() {
                        return Err(BAD);
                    }
                    for (i, glyph) in cov.into_iter().enumerate() {
                        map.insert(glyph, self.glyph(at + 6 + i * 2)?);
                    }
                }
                _ => return Err(BAD),
            }
            return Ok(Lookup::SingleSub(map));
        }
        if sub {
            if format != 1 {
                return Err(BAD);
            }
            let n = self.count(at + 4, 2)?;
            if n != cov.len() {
                return Err(BAD);
            }
            let mut map = BTreeMap::new();
            for (i, glyph) in cov.into_iter().enumerate() {
                let set = self.offset(at, at + 6 + i * 2, 6 + n * 2)?;
                let count = self.count(set, 2)?;
                if count > MAX_LIGATURES_PER_SET {
                    return Err(BAD);
                }
                let mut ligatures = Vec::new();
                for j in 0..count {
                    let lig = self.offset(set, set + 2 + j * 2, 2 + count * 2)?;
                    let replacement = self.glyph(lig)?;
                    let components = self.u(lig + 2)?;
                    if !(2..=64).contains(&components) {
                        return Err(BAD);
                    }
                    self.consume(components)?;
                    let tail = (1..components)
                        .map(|k| self.glyph(lig + 2 + k * 2))
                        .collect::<Result<Vec<_>>>()?;
                    ligatures.push((tail, replacement));
                }
                map.insert(glyph, ligatures);
            }
            return Ok(Lookup::Ligature(map));
        }
        let vf1 = self.u(at + 4)?;
        if kind == 1 {
            let mut map = BTreeMap::new();
            match format {
                1 => {
                    let value = self.value(&mut (at + 6), vf1)?;
                    for glyph in cov {
                        map.insert(glyph, value);
                    }
                }
                2 => {
                    let n = self.count(at + 6, 0)?;
                    if n != cov.len() {
                        return Err(BAD);
                    }
                    let mut cursor = at + 8;
                    for g in cov {
                        map.insert(g, self.value(&mut cursor, vf1)?);
                    }
                }
                _ => return Err(BAD),
            }
            return Ok(Lookup::SinglePos(map));
        }
        let vf2 = self.u(at + 6)?;
        match format {
            1 => {
                let n = self.count(at + 8, 2)?;
                if n != cov.len() {
                    return Err(BAD);
                }
                let mut map = BTreeMap::new();
                for (i, glyph) in cov.into_iter().enumerate() {
                    let set = self.offset(at, at + 10 + i * 2, 10 + n * 2)?;
                    let count = self.count(set, 2)?;
                    let mut cursor = set + 2;
                    for _ in 0..count {
                        let g = self.glyph(cursor)?;
                        cursor += 2;
                        let a = self.value(&mut cursor, vf1)?;
                        let b = self.value(&mut cursor, vf2)?;
                        if map.insert((glyph, g), (a, b)).is_some() {
                            return Err(BAD);
                        }
                    }
                }
                Ok(Lookup::Pair {
                    values: map,
                    consume_second: vf2 != 0,
                })
            }
            2 => {
                let rows = self.u(at + 12)?;
                let cols = self.u(at + 14)?;
                if rows == 0 || cols == 0 || rows * cols > MAX_RECORDS {
                    return Err(BAD);
                }
                self.consume(rows * cols)?;
                let left = self.classes(self.offset(at, at + 8, 16)?, rows)?;
                let right = self.classes(self.offset(at, at + 10, 16)?, cols)?;
                let mut cursor = at + 16;
                let values = (0..rows * cols)
                    .map(|_| Ok((self.value(&mut cursor, vf1)?, self.value(&mut cursor, vf2)?)))
                    .collect::<Result<Vec<_>>>()?;
                Ok(Lookup::Classes {
                    coverage: cov.into_iter().collect(),
                    left,
                    right,
                    cols,
                    values,
                    consume_second: vf2 != 0,
                })
            }
            _ => Err(BAD),
        }
    }
}

impl Layout {
    pub(crate) fn parse(data: &[u8], glyphs: u16, sub: bool) -> Result<Self> {
        let mut t = Table {
            data,
            budget: MAX_RECORDS * 8,
            glyphs,
        };
        if t.u(0)? != 1 || t.u(2)? > 1 {
            return Err(BAD);
        }
        let header = if t.u(2)? == 1 { 14 } else { 10 };
        let scripts = t.offset(0, 4, header)?;
        let features = t.offset(0, 6, header)?;
        let lookups = t.offset(0, 8, header)?;
        let n_lookup = t.count(lookups, 2)?;
        if n_lookup > MAX_LOOKUPS {
            return Err(BAD);
        }
        let mut out = Self::default();
        let mut total_subtables = 0;
        for i in 0..n_lookup {
            let at = t.offset(lookups, lookups + 2 + i * 2, 2 + n_lookup * 2)?;
            let kind = t.u(at)?;
            let flags = t.u(at + 2)?;
            let count = t.count(at + 4, 2)?;
            total_subtables += count;
            if total_subtables > MAX_SUBTABLES {
                return Err(BAD);
            }
            let min = 6 + count * 2 + if flags & 16 != 0 { 2 } else { 0 };
            let mut list = Vec::new();
            for j in 0..count {
                let pos = t.offset(at, at + 6 + j * 2, min)?;
                if flags & !1 == 0 {
                    list.push(t.lookup(pos, kind, sub)?);
                }
            }
            out.lookups.push(list);
        }
        let n_features = t.count(features, 6)?;
        let mut feature_rows = Vec::new();
        for i in 0..n_features {
            let record = features + 2 + i * 6;
            let tag = t.tag(record)?;
            let at = t.offset(features, record + 4, 2 + n_features * 6)?;
            let count = t.count(at + 2, 2)?;
            let mut ids = Vec::new();
            for j in 0..count {
                let id = t.u(at + 4 + j * 2)?;
                if id >= n_lookup {
                    return Err(BAD);
                }
                ids.push(id);
            }
            feature_rows.push((tag, ids));
        }
        let n_scripts = t.count(scripts, 6)?;
        for i in 0..n_scripts {
            let record = scripts + 2 + i * 6;
            let tag = t.tag(record)?;
            let at = t.offset(scripts, record + 4, 2 + n_scripts * 6)?;
            let n_lang = t.count(at + 2, 6)?;
            if t.u(at)? == 0 {
                continue;
            }
            let lang = t.offset(at, at, 4 + n_lang * 6)?;
            let required = t.u(lang + 2)?;
            let count = t.count(lang + 4, 2)?;
            let mut ids = BTreeSet::new();
            for id in (0..count)
                .map(|j| t.u(lang + 6 + j * 2))
                .chain((required != 0xffff).then_some(Ok(required)))
            {
                let id = id?;
                let (tag, indices) = feature_rows.get(id).ok_or(BAD)?;
                if id == required
                    || matches!(
                        tag,
                        b"liga" | b"clig" | b"kern" | b"dist" | b"ccmp" | b"locl" | b"rlig"
                    )
                {
                    ids.extend(indices.iter().copied());
                }
            }
            out.scripts.insert(tag, ids.into_iter().collect());
        }
        Ok(out)
    }
    fn for_script(&self, script: Tag) -> impl Iterator<Item = &Vec<Lookup>> {
        self.scripts
            .get(&script)
            .or_else(|| self.scripts.get(b"DFLT"))
            .into_iter()
            .flatten()
            .map(|&i| &self.lookups[i])
    }
    pub(crate) fn substitute(&self, script: Tag, glyphs: &mut Vec<(u16, usize, usize)>) {
        for lookup in self.for_script(script) {
            let mut i = 0;
            let mut substituted = Vec::with_capacity(glyphs.len());
            while i < glyphs.len() {
                let mut row = glyphs[i];
                for sub in lookup {
                    match sub {
                        Lookup::SingleSub(map) => {
                            if let Some(&g) = map.get(&glyphs[i].0) {
                                row.0 = g;
                                break;
                            }
                        }
                        Lookup::Ligature(map) => {
                            if let Some(ligs) = map.get(&glyphs[i].0)
                                && let Some((tail, g)) = ligs.iter().find(|(tail, _)| {
                                    glyphs.get(i + 1..i + 1 + tail.len()).is_some_and(|rest| {
                                        rest.iter().map(|row| row.0).eq(tail.iter().copied())
                                    })
                                })
                            {
                                row.0 = *g;
                                row.2 = glyphs[i + tail.len()].2;
                                i += tail.len();
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                substituted.push(row);
                i += 1;
            }
            *glyphs = substituted;
        }
    }
    pub(crate) fn position(
        &self,
        script: Tag,
        glyphs: &[u16],
        values: &mut [Adjustment],
        paired: &mut [bool],
    ) {
        for lookup in self.for_script(script) {
            let mut i = 0;
            while i < glyphs.len() {
                let mut step = 1;
                for sub in lookup {
                    if let Lookup::SinglePos(map) = sub
                        && let Some(v) = map.get(&glyphs[i])
                    {
                        values[i].add(*v);
                        break;
                    }
                    let Some(&right) = glyphs.get(i + 1) else {
                        continue;
                    };
                    let pair = match sub {
                        Lookup::Pair {
                            values,
                            consume_second,
                        } => values
                            .get(&(glyphs[i], right))
                            .map(|value| (value, *consume_second)),
                        Lookup::Classes {
                            coverage,
                            left,
                            right: classes,
                            cols,
                            values,
                            consume_second,
                        } if coverage.contains(&glyphs[i]) => values
                            .get(
                                left.get(&glyphs[i]).copied().unwrap_or(0) * cols
                                    + classes.get(&right).copied().unwrap_or(0),
                            )
                            .map(|value| (value, *consume_second)),
                        _ => None,
                    };
                    if let Some(((a, b), consume_second)) = pair {
                        values[i].add(*a);
                        values[i + 1].add(*b);
                        paired[i] = true;
                        if consume_second {
                            step = 2;
                        }
                        break;
                    }
                }
                i += step;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(values: &[u16]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    // OpenType format-specific known answers using small hand-encoded
    // tables, independent of the synthetic font generator.
    fn lookup(data: &[u16], kind: usize, sub: bool) -> Lookup {
        let data = words(data);
        Table {
            data: &data,
            budget: MAX_RECORDS * 8,
            glyphs: 20,
        }
        .lookup(0, kind, sub)
        .unwrap()
    }

    #[test]
    fn single_substitution_formats() {
        for sub in [
            lookup(&[1, 6, 2, 1, 1, 4], 1, true),
            lookup(&[2, 8, 1, 6, 1, 1, 4], 1, true),
        ] {
            let Lookup::SingleSub(map) = sub else {
                panic!("single substitution")
            };
            assert_eq!(map.get(&4), Some(&6));
            assert_eq!(map.get(&5), None);
        }
    }

    #[test]
    fn single_position_formats() {
        let Lookup::SinglePos(map) =
            lookup(&[1, 12, 7, 10, 20, (-30i16) as u16, 1, 1, 4], 1, false)
        else {
            panic!("single positioning")
        };
        assert_eq!(
            map[&4],
            Adjustment {
                x: 10,
                y: 20,
                advance: -30
            }
        );
        let Lookup::SinglePos(map) =
            lookup(&[2, 12, 4, 2, 5, (-7i16) as u16, 2, 1, 4, 5, 0], 1, false)
        else {
            panic!("single positioning")
        };
        assert_eq!(map[&4].advance, 5);
        assert_eq!(map[&5].advance, -7);
    }

    #[test]
    fn explicit_pair_positions_both_glyphs() {
        let Lookup::Pair { values: map, .. } = lookup(
            &[1, 20, 4, 1, 1, 12, 1, 3, (-40i16) as u16, 10, 1, 1, 2],
            2,
            false,
        ) else {
            panic!("pair")
        };
        assert_eq!(map[&(2, 3)].0.advance, -40);
        assert_eq!(map[&(2, 3)].1.x, 10);
    }

    fn fixture_table(tag: &[u8; 4]) -> &'static [u8] {
        let data = include_bytes!("../../../fixtures/fonts/xenora-synth.ttf");
        for row in data[12..]
            .as_chunks::<16>()
            .0
            .iter()
            .take(u16::from_be_bytes([data[4], data[5]]) as usize)
        {
            if row[..4] == *tag {
                let offset = u32::from_be_bytes(row[8..12].try_into().unwrap()) as usize;
                let len = u32::from_be_bytes(row[12..16].try_into().unwrap()) as usize;
                return &data[offset..offset + len];
            }
        }
        panic!("missing table");
    }

    #[test]
    fn layout_offsets_and_truncation_corpus() {
        for (tag, sub) in [(b"GSUB", true), (b"GPOS", false)] {
            let table = fixture_table(tag);
            let mut broken = table.to_vec();
            broken[4..6].fill(0);
            assert!(Layout::parse(&broken, 103, sub).is_err());
            for end in 0..10 {
                assert!(Layout::parse(&table[..end], 103, sub).is_err());
            }
            let mut seed = 0x41ded123u32;
            for i in 0..8192 {
                let mut mutated = table.to_vec();
                for _ in 0..(i % 4 + 1) {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    let index = (seed as usize) % mutated.len();
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    mutated[index] = (seed >> 16) as u8;
                }
                if i % 3 == 0 {
                    let len = (seed as usize) % mutated.len();
                    mutated.truncate(len);
                }
                let _ = Layout::parse(&mutated, 103, sub);
            }
        }
    }
}
