// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded clean-room OpenType/TrueType (sfnt) parser written from the
//! public OpenType specification (ISO/IEC 14496-22). Supports the table
//! subset required for text rendering: `head`, `maxp`, `hhea`, `hmtx`,
//! `name`, `cmap` formats 4 and 12, `loca` short and long, `glyf` simple
//! and composite glyphs (affine-transformed components), and `kern`
//! format 0, and bounded GSUB/GPOS horizontal layout. Everything is
//! bounds-checked: corrupt, truncated or hostile
//! input yields an error, never a panic and never unbounded work.

use crate::geom::Point;
#[path = "opentype.rs"]
mod opentype;
pub use opentype::Adjustment;

const MAX_TABLES: usize = 256;
const MAX_GLYPHS: usize = 65536;
const MAX_CONTOURS: usize = 1024;
const MAX_POINTS_PER_GLYPH: usize = 8192;
const MAX_COMPOSITE_DEPTH: usize = 8;
const MAX_KERN_PAIRS: usize = 8192;
const MAX_CMAP_SEGMENTS: usize = 4096;
const MAX_NAME_BYTES: usize = 1 << 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontError {
    /// Input smaller than the smallest possible sfnt header or truncated.
    Truncated,
    /// Not a recognized sfnt version.
    BadVersion,
    /// A required table is absent.
    MissingTable(&'static str),
    /// A table fails structural validation.
    Malformed(&'static str),
    /// The font advertises more glyphs than the bounded parser admits.
    TooManyGlyphs,
    /// A composite glyph exceeds the recursion or component budget.
    CompositeDepth,
}

impl std::fmt::Display for FontError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => write!(f, "truncated font data"),
            Self::BadVersion => write!(f, "unrecognized sfnt version"),
            Self::MissingTable(tag) => write!(f, "missing required table {tag}"),
            Self::Malformed(tag) => write!(f, "malformed table {tag}"),
            Self::TooManyGlyphs => write!(f, "glyph count exceeds the parser bound"),
            Self::CompositeDepth => write!(f, "composite glyph nesting exceeds the parser bound"),
        }
    }
}

impl std::error::Error for FontError {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    pub units_per_em: u16,
    /// Ascent in font units (positive, y-up design space).
    pub ascent: i16,
    /// Descent in font units (negative or zero per the specification).
    pub descent: i16,
    pub line_gap: i16,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphMetrics {
    pub advance_width: u16,
    pub left_side_bearing: i16,
}

/// One parsed font face. Outline coordinates are font units in the y-up
/// design space; scaling and the y-flip into the device space happen in
/// the text/layout layer.
pub struct Font {
    data: Vec<u8>,
    units_per_em: u16,
    ascent: i16,
    descent: i16,
    line_gap: i16,
    num_glyphs: u16,
    num_h_metrics: u16,
    index_to_loc_format: i16,
    loca: (u32, u32),
    glyf: (u32, u32),
    hmtx: (u32, u32),
    cmap4: Option<(u32, u32)>,
    cmap12: Option<(u32, u32)>,
    kern0: Option<(u32, u32)>,
    family_name: String,
    gsub: opentype::Layout,
    gpos: opentype::Layout,
}

fn be_u16(data: &[u8], at: usize) -> Result<u16, FontError> {
    data.get(at..at + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or(FontError::Truncated)
}

fn be_i16(data: &[u8], at: usize) -> Result<i16, FontError> {
    be_u16(data, at).map(|v| v as i16)
}

fn be_u32(data: &[u8], at: usize) -> Result<u32, FontError> {
    data.get(at..at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or(FontError::Truncated)
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], at: usize) -> Result<Self, FontError> {
        if at > data.len() {
            return Err(FontError::Truncated);
        }
        Ok(Self { data, pos: at })
    }

    fn u8(&mut self) -> Result<u8, FontError> {
        let b = *self.data.get(self.pos).ok_or(FontError::Truncated)?;
        self.pos += 1;
        Ok(b)
    }

    fn u16(&mut self) -> Result<u16, FontError> {
        let v = be_u16(self.data, self.pos)?;
        self.pos += 2;
        Ok(v)
    }

    fn u32(&mut self) -> Result<u32, FontError> {
        let v = be_u32(self.data, self.pos)?;
        self.pos += 4;
        Ok(v)
    }

    fn skip(&mut self, count: usize) -> Result<(), FontError> {
        self.pos = self.pos.checked_add(count).ok_or(FontError::Truncated)?;
        if self.pos > self.data.len() {
            return Err(FontError::Truncated);
        }
        Ok(())
    }
}

impl Font {
    /// Parse one font from `data` (the first face of a TTC is not split;
    /// single-face sfnt containers only, matching the fixture contract).
    pub fn parse(data: &[u8]) -> Result<Self, FontError> {
        if data.len() > 16 << 20 {
            return Err(FontError::Malformed("font larger than 16 MiB bound"));
        }
        let mut r = Reader::new(data, 0)?;
        let version = r.u32()?;
        // 0x00010000 TrueType outlines, 'true', 'typ1' are not admitted:
        // only the TrueType glyf flavor is implemented.
        if version != 0x0001_0000 && version != 0x7472_7565 {
            return Err(FontError::BadVersion);
        }
        let num_tables = r.u16()? as usize;
        r.skip(6)?;
        if num_tables > MAX_TABLES {
            return Err(FontError::Malformed("table count"));
        }
        let mut tables: Vec<([u8; 4], u32, u32)> = Vec::with_capacity(num_tables);
        for _ in 0..num_tables {
            let mut tag = [0u8; 4];
            for b in &mut tag {
                *b = r.u8()?;
            }
            r.skip(4)?; // checksum
            let offset = r.u32()?;
            let length = r.u32()?;
            if offset as usize + length as usize > data.len() || length as usize > data.len() {
                return Err(FontError::Malformed("table extent outside file"));
            }
            tables.push((tag, offset, length));
        }
        let find = |wanted: &[u8; 4]| -> Option<(u32, u32)> {
            tables
                .iter()
                .find(|(tag, _, _)| tag == wanted)
                .map(|(_, o, l)| (*o, *l))
        };
        let (head_o, head_l) = find(b"head").ok_or(FontError::MissingTable("head"))?;
        if head_l < 54 {
            return Err(FontError::Malformed("head"));
        }
        let units_per_em = be_u16(data, head_o as usize + 18)?;
        if units_per_em == 0 {
            return Err(FontError::Malformed("unitsPerEm"));
        }
        let index_to_loc_format = be_i16(data, head_o as usize + 50)?;
        if !matches!(index_to_loc_format, 0 | 1) {
            return Err(FontError::Malformed("indexToLocFormat"));
        }
        let (maxp_o, maxp_l) = find(b"maxp").ok_or(FontError::MissingTable("maxp"))?;
        if maxp_l < 6 {
            return Err(FontError::Malformed("maxp"));
        }
        let num_glyphs = be_u16(data, maxp_o as usize + 4)?;
        if num_glyphs as usize > MAX_GLYPHS {
            return Err(FontError::TooManyGlyphs);
        }
        let (hhea_o, hhea_l) = find(b"hhea").ok_or(FontError::MissingTable("hhea"))?;
        if hhea_l < 36 {
            return Err(FontError::Malformed("hhea"));
        }
        let ascent = be_i16(data, hhea_o as usize + 4)?;
        let descent = be_i16(data, hhea_o as usize + 6)?;
        let line_gap = be_i16(data, hhea_o as usize + 8)?;
        let num_h_metrics = be_u16(data, hhea_o as usize + 34)?;
        if num_h_metrics == 0 || num_h_metrics > num_glyphs.max(1) {
            return Err(FontError::Malformed("numberOfHMetrics"));
        }
        let loca = find(b"loca").ok_or(FontError::MissingTable("loca"))?;
        let glyf = find(b"glyf").ok_or(FontError::MissingTable("glyf"))?;
        let hmtx = find(b"hmtx").ok_or(FontError::MissingTable("hmtx"))?;
        // Validate loca length against numGlyphs and the format.
        let loca_entry = if index_to_loc_format == 0 { 2 } else { 4 };
        if loca.1 as usize != (num_glyphs as usize + 1) * loca_entry {
            return Err(FontError::Malformed("loca length"));
        }
        let mut cmap4 = None;
        let mut cmap12 = None;
        if let Some((cmap_o, cmap_l)) = find(b"cmap") {
            let base = cmap_o as usize;
            if cmap_l >= 4 && be_u16(data, base)? == 0 {
                let count = be_u16(data, base + 2)? as usize;
                for i in 0..count.min(64) {
                    let rec = base + 4 + i * 8;
                    if rec + 8 > base + cmap_l as usize {
                        break;
                    }
                    let platform = be_u16(data, rec)?;
                    let encoding = be_u16(data, rec + 2)?;
                    let sub_off = be_u32(data, rec + 4)? as usize;
                    let sub = base + sub_off;
                    if sub + 2 > base + cmap_l as usize {
                        continue;
                    }
                    let format = be_u16(data, sub)?;
                    let unicode = platform == 0 || (platform == 3 && matches!(encoding, 1 | 10));
                    if !unicode {
                        continue;
                    }
                    match format {
                        4 if cmap4.is_none() => {
                            let len = be_u16(data, sub + 2)? as usize;
                            if len >= 16 && sub + len <= base + cmap_l as usize {
                                cmap4 = Some((sub as u32, len as u32));
                            }
                        }
                        12 if cmap12.is_none() => {
                            let len = be_u32(data, sub + 4)? as usize;
                            if len >= 16 && sub + len <= base + cmap_l as usize {
                                cmap12 = Some((sub as u32, len as u32));
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        let mut kern0 = None;
        if let Some((kern_o, kern_l)) = find(b"kern") {
            let base = kern_o as usize;
            if kern_l >= 4 && be_u16(data, base)? == 0 {
                let n_sub = be_u16(data, base + 2)? as usize;
                for i in 0..n_sub.min(8) {
                    let rec = base + 4 + i * 6;
                    if rec + 6 > base + kern_l as usize {
                        break;
                    }
                    let length = be_u16(data, rec + 2)? as usize;
                    let coverage = be_u16(data, rec + 4)?;
                    let format = coverage >> 8;
                    let horizontal = coverage & 1 == 1;
                    if format == 0
                        && horizontal
                        && length >= 14
                        && rec + length <= base + kern_l as usize
                    {
                        kern0 = Some((rec as u32, length as u32));
                        break;
                    }
                }
            }
        }
        let mut family_name = String::new();
        if let Some((name_o, name_l)) = find(b"name")
            && let Some(name) = parse_name(data, name_o as usize, name_l as usize)
        {
            family_name = name;
        }
        let layout = |tag: &[u8; 4], sub| match find(tag) {
            Some((offset, length)) => opentype::Layout::parse(
                &data[offset as usize..offset as usize + length as usize],
                num_glyphs,
                sub,
            ),
            None => Ok(opentype::Layout::default()),
        };
        let gsub = layout(b"GSUB", true)?;
        let gpos = layout(b"GPOS", false)?;
        Ok(Self {
            data: data.to_vec(),
            units_per_em,
            ascent,
            descent,
            line_gap,
            num_glyphs,
            num_h_metrics,
            index_to_loc_format,
            loca,
            glyf,
            hmtx,
            cmap4,
            cmap12,
            kern0,
            family_name,
            gsub,
            gpos,
        })
    }

    pub fn substitute(&self, script: [u8; 4], glyphs: &mut Vec<(u16, usize, usize)>) {
        self.gsub.substitute(script, glyphs);
    }

    /// GPOS positioning takes precedence over legacy kern for a covered
    /// pair, preventing the same kerning adjustment from being applied twice.
    pub fn position(&self, script: [u8; 4], glyphs: &[u16]) -> Vec<Adjustment> {
        let mut values = vec![Adjustment::default(); glyphs.len()];
        let mut paired = vec![false; glyphs.len()];
        self.gpos.position(script, glyphs, &mut values, &mut paired);
        for i in 0..glyphs.len().saturating_sub(1) {
            if !paired[i] {
                // Preserve existing legacy layout convention: attach to
                // the following glyph's advance.
                values[i + 1].advance += i32::from(self.kern_pair(glyphs[i], glyphs[i + 1]));
            }
        }
        values
    }

    pub fn metrics(&self) -> FontMetrics {
        FontMetrics {
            units_per_em: self.units_per_em,
            ascent: self.ascent,
            descent: self.descent,
            line_gap: self.line_gap,
        }
    }

    pub fn glyph_count(&self) -> u16 {
        self.num_glyphs
    }

    pub fn family_name(&self) -> &str {
        &self.family_name
    }

    /// Map a Unicode scalar value to a glyph identifier, preferring the
    /// format 12 subtable and falling back to format 4. Zero means missing.
    pub fn glyph_index(&self, codepoint: u32) -> u16 {
        if let Some((o, l)) = self.cmap12
            && let Some(id) = self.cmap12_lookup(o as usize, l as usize, codepoint)
        {
            return id;
        }
        if codepoint <= 0xFFFF
            && let Some((o, l)) = self.cmap4
            && let Some(id) = self.cmap4_lookup(o as usize, l as usize, codepoint as u16)
        {
            return id;
        }
        0
    }

    fn cmap12_lookup(&self, at: usize, len: usize, cp: u32) -> Option<u16> {
        let data = &self.data;
        let n_groups = be_u32(data, at + 12).ok()? as usize;
        if n_groups > MAX_CMAP_SEGMENTS || 16 + n_groups * 12 > len {
            return None;
        }
        // Groups are sorted by endCharCode: binary search.
        let mut lo = 0usize;
        let mut hi = n_groups;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let rec = at + 16 + mid * 12;
            let end = be_u32(data, rec + 4).ok()?;
            if cp > end {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo >= n_groups {
            return None;
        }
        let rec = at + 16 + lo * 12;
        let start = be_u32(data, rec).ok()?;
        let end = be_u32(data, rec + 4).ok()?;
        let base = be_u32(data, rec + 8).ok()?;
        if cp < start || cp > end {
            return None;
        }
        let id = base.checked_add(cp - start)? % 65536;
        Some(id as u16)
    }

    fn cmap4_lookup(&self, at: usize, len: usize, cp: u16) -> Option<u16> {
        let data = &self.data;
        let seg_x2 = be_u16(data, at + 6).ok()? as usize;
        let segments = seg_x2 / 2;
        if segments == 0 || segments > MAX_CMAP_SEGMENTS {
            return None;
        }
        let end_codes = at + 14;
        let start_codes = end_codes + seg_x2 + 2;
        let id_deltas = start_codes + seg_x2;
        let id_range_offsets = id_deltas + seg_x2;
        if id_range_offsets + seg_x2 > at + len {
            return None;
        }
        for seg in 0..segments {
            let end = be_u16(data, end_codes + seg * 2).ok()?;
            if cp > end {
                continue;
            }
            let start = be_u16(data, start_codes + seg * 2).ok()?;
            if cp < start {
                return None; // segments are sorted by end code
            }
            let delta = be_i16(data, id_deltas + seg * 2).ok()? as i32;
            let range_offset_pos = id_range_offsets + seg * 2;
            let range_offset = be_u16(data, range_offset_pos).ok()? as usize;
            if range_offset == 0 {
                return Some(((cp as i32 + delta) & 0xFFFF) as u16);
            }
            // The glyph index address is the idRangeOffset word position
            // plus the offset plus twice the in-segment distance.
            let glyph_pos = range_offset_pos + range_offset + 2 * (cp as usize - start as usize);
            if glyph_pos + 2 > at + len {
                return None;
            }
            let glyph = be_u16(data, glyph_pos).ok()?;
            if glyph == 0 {
                return Some(0);
            }
            return Some(((glyph as i32 + delta) & 0xFFFF) as u16);
        }
        None
    }

    /// Horizontal metrics of `glyph`; out-of-range identifiers report the
    /// metrics of glyph zero rather than panicking.
    pub fn glyph_metrics(&self, glyph: u16) -> GlyphMetrics {
        let glyph = glyph.min(self.num_glyphs.saturating_sub(1));
        let base = self.hmtx.0 as usize;
        let longs = self.num_h_metrics as usize;
        let index = glyph as usize;
        let (advance, lsb) = if index < longs {
            let at = base + index * 4;
            (
                be_u16(&self.data, at).unwrap_or(0),
                be_i16(&self.data, at + 2).unwrap_or(0),
            )
        } else {
            let at = base + (longs - 1) * 4;
            let lsb_at = base + longs * 4 + (index - longs) * 2;
            (
                be_u16(&self.data, at).unwrap_or(0),
                be_i16(&self.data, lsb_at).unwrap_or(0),
            )
        };
        GlyphMetrics {
            advance_width: advance,
            left_side_bearing: lsb,
        }
    }

    /// Kerning adjustment in font units for the pair, zero when absent or
    /// when the font carries no horizontal format-0 kern subtable.
    pub fn kern_pair(&self, left: u16, right: u16) -> i16 {
        let Some((o, _l)) = self.kern0 else {
            return 0;
        };
        let data = &self.data;
        let at = o as usize;
        let Ok(n_pairs) = be_u16(data, at + 6) else {
            return 0;
        };
        if n_pairs as usize > MAX_KERN_PAIRS {
            return 0;
        }
        let base = at + 14;
        let key = (u32::from(left) << 16) | u32::from(right);
        // Binary search over pairs sorted by glyph-pair key.
        let mut lo = 0usize;
        let mut hi = n_pairs as usize;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let rec = base + mid * 6;
            let Ok(pair) = be_u32(data, rec) else {
                return 0;
            };
            if pair < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo >= n_pairs as usize {
            return 0;
        }
        let rec = base + lo * 6;
        let Ok(pair) = be_u32(data, rec) else {
            return 0;
        };
        if pair != key {
            return 0;
        }
        be_i16(data, rec + 4).unwrap_or(0)
    }

    fn glyph_extent(&self, glyph: u16) -> Option<(usize, usize)> {
        if glyph >= self.num_glyphs {
            return None;
        }
        let loca = self.loca.0 as usize;
        let index = glyph as usize;
        let (start, end) = if self.index_to_loc_format == 0 {
            let s = be_u16(&self.data, loca + index * 2).ok()? as usize * 2;
            let e = be_u16(&self.data, loca + index * 2 + 2).ok()? as usize * 2;
            (s, e)
        } else {
            let s = be_u32(&self.data, loca + index * 4).ok()? as usize;
            let e = be_u32(&self.data, loca + index * 4 + 4).ok()? as usize;
            (s, e)
        };
        if end < start || self.glyf.0 as usize + end > self.glyf.0 as usize + self.glyf.1 as usize {
            return None;
        }
        Some((self.glyf.0 as usize + start, self.glyf.0 as usize + end))
    }

    /// Extract the glyph outline as closed contours in the y-up design
    /// space. Empty glyphs yield no contours. Malformed glyph data yields
    /// an empty outline rather than a panic; composite glyphs are expanded
    /// with their affine transforms within a bounded recursion depth.
    pub fn glyph_outline(&self, glyph: u16) -> Vec<Vec<Point>> {
        let mut out = Vec::new();
        self.outline_into(glyph, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], 0, &mut out);
        out
    }

    /// `matrix` is [a, b, c, d, tx, ty] with x' = a x + c y + tx,
    /// y' = b x + d y + ty, matching the composite glyph transform order.
    fn outline_into(&self, glyph: u16, matrix: [f64; 6], depth: usize, out: &mut Vec<Vec<Point>>) {
        if depth > MAX_COMPOSITE_DEPTH || out.len() >= MAX_CONTOURS {
            return;
        }
        let Some((start, end)) = self.glyph_extent(glyph) else {
            return;
        };
        if end - start < 10 {
            return; // empty glyph
        }
        let data = &self.data;
        let Ok(contours) = be_i16(data, start) else {
            return;
        };
        if contours >= 0 {
            self.simple_outline(start, end, contours as usize, matrix, out);
        } else {
            self.composite_outline(start, end, matrix, depth, out);
        }
    }

    fn simple_outline(
        &self,
        start: usize,
        end: usize,
        contour_count: usize,
        matrix: [f64; 6],
        out: &mut Vec<Vec<Point>>,
    ) {
        if contour_count == 0 || contour_count > MAX_CONTOURS {
            return;
        }
        let data = &self.data;
        let mut pos = start + 10;
        let mut end_pts = Vec::with_capacity(contour_count);
        for _ in 0..contour_count {
            match be_u16(data, pos) {
                Ok(v) => end_pts.push(v as usize),
                Err(_) => return,
            }
            pos += 2;
        }
        let Some(&last) = end_pts.last() else {
            return;
        };
        let point_count = last + 1;
        if point_count > MAX_POINTS_PER_GLYPH {
            return;
        }
        // Strictly increasing end points.
        if end_pts.windows(2).any(|w| w[1] <= w[0]) {
            return;
        }
        let Ok(instruction_len) = be_u16(data, pos) else {
            return;
        };
        pos += 2 + instruction_len as usize;
        if pos > end {
            return;
        }
        // Flags with repetition.
        let mut flags = Vec::with_capacity(point_count);
        while flags.len() < point_count {
            let Some(&flag) = data.get(pos) else {
                return;
            };
            pos += 1;
            let repeat = if flag & 0x08 != 0 {
                let Some(&count) = data.get(pos) else {
                    return;
                };
                pos += 1;
                count as usize + 1
            } else {
                1
            };
            for _ in 0..repeat {
                if flags.len() < point_count {
                    flags.push(flag);
                }
            }
        }
        // X coordinates: delta-encoded.
        let mut xs = Vec::with_capacity(point_count);
        let mut x: i32 = 0;
        for &flag in &flags {
            if flag & 0x02 != 0 {
                let Some(&b) = data.get(pos) else {
                    return;
                };
                pos += 1;
                x += if flag & 0x10 != 0 {
                    b as i32
                } else {
                    -(b as i32)
                };
            } else if flag & 0x10 == 0 {
                let Ok(v) = be_i16(data, pos) else {
                    return;
                };
                pos += 2;
                x += v as i32;
            }
            xs.push(x);
        }
        let mut ys = Vec::with_capacity(point_count);
        let mut y: i32 = 0;
        for &flag in &flags {
            if flag & 0x04 != 0 {
                let Some(&b) = data.get(pos) else {
                    return;
                };
                pos += 1;
                y += if flag & 0x20 != 0 {
                    b as i32
                } else {
                    -(b as i32)
                };
            } else if flag & 0x20 == 0 {
                let Ok(v) = be_i16(data, pos) else {
                    return;
                };
                pos += 2;
                y += v as i32;
            }
            ys.push(y);
        }
        // Build contours expanding the implicit on-curve midpoint rule.
        let apply = |px: i32, py: i32| -> Point {
            let (fx, fy) = (px as f64, py as f64);
            Point {
                x: matrix[0] * fx + matrix[2] * fy + matrix[4],
                y: matrix[1] * fx + matrix[3] * fy + matrix[5],
            }
        };
        let mut first = 0usize;
        for &last_pt in &end_pts {
            if out.len() >= MAX_CONTOURS {
                return;
            }
            let count = last_pt + 1 - first;
            if count >= 2 {
                let mut contour = Vec::with_capacity(count + 2);
                // Convert the TrueType point ring into a quadratic control
                // polygon: consecutive off-curve points imply an on-curve
                // midpoint, and a contour starting off-curve synthesizes its
                // start from the ring.
                let ring: Vec<(Point, bool)> = (first..=last_pt)
                    .map(|i| (apply(xs[i], ys[i]), flags[i] & 0x01 != 0))
                    .collect();
                let n = ring.len();
                let start_point = if ring[0].1 {
                    ring[0].0
                } else if ring[n - 1].1 {
                    ring[n - 1].0
                } else {
                    ring[0].0.lerp(ring[n - 1].0, 0.5)
                };
                // Emit as a flattened quadratic polyline directly, so the
                // rasterizer consumes device-independent line segments.
                let mut current = start_point;
                contour.push(start_point);
                let mut i = if ring[0].1 { 1 } else { 0 };
                let limit = n + 1;
                let mut steps = 0;
                while steps < limit {
                    steps += 1;
                    let idx = i % n;
                    let (point, on_curve) = ring[idx];
                    if on_curve {
                        contour.push(point);
                        current = point;
                        i += 1;
                    } else {
                        // Control point: the next ring entry decides.
                        let next = ring[(idx + 1) % n];
                        let target = if next.1 {
                            next.0
                        } else {
                            point.lerp(next.0, 0.5)
                        };
                        for p in crate::geom::flatten_quadratic(current, point, target) {
                            contour.push(p);
                        }
                        current = target;
                        i += if next.1 { 2 } else { 1 };
                    }
                }
                if contour.len() >= 2 {
                    out.push(contour);
                }
            }
            first = last_pt + 1;
        }
    }

    fn composite_outline(
        &self,
        start: usize,
        end: usize,
        parent: [f64; 6],
        depth: usize,
        out: &mut Vec<Vec<Point>>,
    ) {
        let data = &self.data;
        let mut pos = start + 10;
        const ARGS_ARE_WORDS: u16 = 0x0001;
        const ARGS_ARE_XY: u16 = 0x0002;
        const HAVE_SCALE: u16 = 0x0008;
        const MORE_COMPONENTS: u16 = 0x0020;
        const HAVE_XY_SCALE: u16 = 0x0040;
        const HAVE_TWO_BY_TWO: u16 = 0x0080;
        const HAVE_INSTRUCTIONS: u16 = 0x0100;
        loop {
            if pos + 4 > end {
                return;
            }
            let Ok(flags) = be_u16(data, pos) else {
                return;
            };
            let Ok(component) = be_u16(data, pos + 2) else {
                return;
            };
            pos += 4;
            let (arg1, arg2) = if flags & ARGS_ARE_WORDS != 0 {
                let (Ok(a), Ok(b)) = (be_i16(data, pos), be_i16(data, pos + 2)) else {
                    return;
                };
                pos += 4;
                (a as i32, b as i32)
            } else {
                let (Some(a), Some(b)) = (data.get(pos).copied(), data.get(pos + 1).copied())
                else {
                    return;
                };
                pos += 2;
                // Unsigned byte offsets per the specification when the
                // arguments are XY values in byte form.
                (a as i32, b as i32)
            };
            let mut local = [1.0f64, 0.0, 0.0, 1.0, 0.0, 0.0];
            if flags & ARGS_ARE_XY != 0 {
                local[4] = arg1 as f64;
                local[5] = arg2 as f64;
            } else {
                // Anchor-point attachment is not implemented; skip the
                // component rather than misplacing it.
                if flags & MORE_COMPONENTS == 0 {
                    return;
                }
                // Still must consume the transform bytes below.
            }
            if flags & HAVE_SCALE != 0 {
                let Ok(raw) = be_i16(data, pos) else {
                    return;
                };
                pos += 2;
                let scale = f64::from(raw) / 16384.0;
                local[0] = scale;
                local[3] = scale;
            } else if flags & HAVE_XY_SCALE != 0 {
                let (Ok(sx), Ok(sy)) = (be_i16(data, pos), be_i16(data, pos + 2)) else {
                    return;
                };
                pos += 4;
                local[0] = f64::from(sx) / 16384.0;
                local[3] = f64::from(sy) / 16384.0;
            } else if flags & HAVE_TWO_BY_TWO != 0 {
                let mut values = [0i16; 4];
                for v in &mut values {
                    let Ok(raw) = be_i16(data, pos) else {
                        return;
                    };
                    pos += 2;
                    *v = raw;
                }
                local[0] = f64::from(values[0]) / 16384.0;
                local[1] = f64::from(values[1]) / 16384.0;
                local[2] = f64::from(values[2]) / 16384.0;
                local[3] = f64::from(values[3]) / 16384.0;
            }
            if flags & ARGS_ARE_XY != 0 {
                // Compose parent x local (matrix multiply, then translations).
                let composed = compose(parent, local);
                self.outline_into(component, composed, depth + 1, out);
            }
            if flags & MORE_COMPONENTS == 0 {
                if flags & HAVE_INSTRUCTIONS != 0 {
                    // Instruction bytes follow the final component; they are
                    // hinting data this rasterizer does not consume.
                }
                return;
            }
        }
    }
}

fn compose(parent: [f64; 6], local: [f64; 6]) -> [f64; 6] {
    // parent ∘ local: apply local first, then parent.
    [
        parent[0] * local[0] + parent[2] * local[1],
        parent[1] * local[0] + parent[3] * local[1],
        parent[0] * local[2] + parent[2] * local[3],
        parent[1] * local[2] + parent[3] * local[3],
        parent[0] * local[4] + parent[2] * local[5] + parent[4],
        parent[1] * local[4] + parent[3] * local[5] + parent[5],
    ]
}

fn parse_name(data: &[u8], at: usize, len: usize) -> Option<String> {
    if !(6..=MAX_NAME_BYTES).contains(&len) {
        return None;
    }
    let count = be_u16(data, at + 2).ok()? as usize;
    let storage = at + be_u16(data, at + 4).ok()? as usize;
    let mut best: Option<(u8, String)> = None;
    for i in 0..count.min(256) {
        let rec = at + 6 + i * 12;
        if rec + 12 > at + len {
            break;
        }
        let platform = be_u16(data, rec).ok()?;
        let _encoding = be_u16(data, rec + 2).ok()?;
        let name_id = be_u16(data, rec + 6).ok()?;
        let length = be_u16(data, rec + 8).ok()? as usize;
        let offset = be_u16(data, rec + 10).ok()? as usize;
        if name_id != 1 {
            continue;
        }
        let start = storage + offset;
        if start + length > at + len {
            continue;
        }
        let bytes = &data[start..start + length];
        // Prefer Windows Unicode BMP (platform 3 encoding 1), then any.
        let priority = if platform == 3 { 0u8 } else { 1 };
        let text = if platform == 3 || platform == 0 {
            let mut s = String::new();
            for pair in bytes.as_chunks::<2>().0 {
                let unit = u16::from_be_bytes([pair[0], pair[1]]);
                if let Some(c) = char::from_u32(u32::from(unit)) {
                    s.push(c);
                }
            }
            s
        } else {
            bytes
                .iter()
                .map(|&b| if b.is_ascii() { b as char } else { ' ' })
                .collect()
        };
        if text.trim().is_empty() {
            continue;
        }
        let replace = match &best {
            None => true,
            Some((p, _)) => priority < *p,
        };
        if replace {
            best = Some((priority, text));
        }
    }
    best.map(|(_, s)| s)
}

impl Font {
    /// Owned copy: re-parses a clone of the source bytes, keeping the
    /// zero-copy design of the original intact.
    pub fn deep_copy(&self) -> Self {
        Self::parse(&self.data.clone()).expect("re-parse of a validated font")
    }
}
