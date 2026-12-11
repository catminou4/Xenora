// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded script itemization and implicit bidirectional levels. The supported
//! Unicode subset covers Latin, Hebrew, Arabic, Han, kana, numbers and common
//! punctuation. Explicit embedding/isolate controls and shaping of joining
//! scripts are outside this subset.

use crate::ttf::Font;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Script {
    Common,
    Latin,
    Hebrew,
    Arabic,
    Han,
    Kana,
}

impl Script {
    pub fn from_id(id: u16) -> Option<Self> {
        Some(match id {
            0 => Self::Common,
            1 => Self::Latin,
            2 => Self::Hebrew,
            3 => Self::Arabic,
            4 => Self::Han,
            5 => Self::Kana,
            _ => return None,
        })
    }

    pub fn tag(self) -> [u8; 4] {
        *match self {
            Self::Common => b"DFLT",
            Self::Latin => b"latn",
            Self::Hebrew => b"hebr",
            Self::Arabic => b"arab",
            Self::Han => b"hani",
            Self::Kana => b"kana",
        }
    }
}

pub fn script(ch: char) -> Script {
    match ch as u32 {
        0x0041..=0x005a | 0x0061..=0x007a | 0x00c0..=0x024f | 0x1e00..=0x1eff => Script::Latin,
        0x0590..=0x05ff | 0xfb1d..=0xfb4f => Script::Hebrew,
        0x0600..=0x08ff | 0xfb50..=0xfdff | 0xfe70..=0xfeff => Script::Arabic,
        0x3400..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af => Script::Han,
        0x3040..=0x30ff | 0x31f0..=0x31ff => Script::Kana,
        _ => Script::Common,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Left,
    Right,
    Arabic,
    EuropeanNumber,
    ArabicNumber,
    Mark,
    EuropeanSeparator,
    CommonSeparator,
    Terminator,
    Neutral,
}

fn direction(ch: char) -> Direction {
    match ch {
        '0'..='9' | '\u{06f0}'..='\u{06f9}' => Direction::EuropeanNumber,
        '\u{0660}'..='\u{0669}' => Direction::ArabicNumber,
        '+' | '-' => Direction::EuropeanSeparator,
        '.' | ',' | ':' | '\u{060c}' => Direction::CommonSeparator,
        '$' | '%' | '#' | '\u{00a2}'..='\u{00a5}' | '\u{20a0}'..='\u{20cf}' => {
            Direction::Terminator
        }
        '\u{0300}'..='\u{036f}'
        | '\u{0591}'..='\u{05bd}'
        | '\u{05bf}'
        | '\u{05c1}'..='\u{05c2}'
        | '\u{05c4}'..='\u{05c5}'
        | '\u{0610}'..='\u{061a}'
        | '\u{064b}'..='\u{065f}'
        | '\u{0670}' => Direction::Mark,
        '\u{200e}' => Direction::Left,
        '\u{200f}' => Direction::Right,
        _ => match script(ch) {
            Script::Hebrew => Direction::Right,
            Script::Arabic => Direction::Arabic,
            Script::Common => Direction::Neutral,
            _ => Direction::Left,
        },
    }
}

pub fn bidi_levels(text: &[char], rtl: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for paragraph in text.split_inclusive(|&ch| ch == '\n' || ch == '\r' || ch == '\u{2029}') {
        let end = paragraph.len();
        if matches!(paragraph.last(), Some('\n' | '\r' | '\u{2029}')) {
            out.extend(paragraph_levels(&paragraph[..end - 1], rtl));
            out.push(u8::from(rtl));
        } else {
            out.extend(paragraph_levels(paragraph, rtl));
        }
    }
    out
}

fn paragraph_levels(text: &[char], rtl: bool) -> Vec<u8> {
    let base = u8::from(rtl);
    let base_dir = if rtl {
        Direction::Right
    } else {
        Direction::Left
    };
    // Weak-type rules for the supported classes (Unicode UAX #9, W1-W7).
    let mut dirs = Vec::with_capacity(text.len());
    let mut prev = base_dir;
    let mut strong = base_dir;
    for &ch in text {
        let mut dir = direction(ch);
        if dir == Direction::Mark {
            dir = prev;
        }
        if matches!(dir, Direction::Left | Direction::Right | Direction::Arabic) {
            strong = dir;
        }
        if dir == Direction::EuropeanNumber && strong == Direction::Arabic {
            dir = Direction::ArabicNumber;
        }
        prev = dir;
        dirs.push(if dir == Direction::Arabic {
            Direction::Right
        } else {
            dir
        });
    }
    for i in 1..dirs.len().saturating_sub(1) {
        let surrounding = dirs[i - 1];
        if surrounding == dirs[i + 1]
            && (surrounding == Direction::EuropeanNumber
                && matches!(
                    dirs[i],
                    Direction::EuropeanSeparator | Direction::CommonSeparator
                )
                || surrounding == Direction::ArabicNumber && dirs[i] == Direction::CommonSeparator)
        {
            dirs[i] = surrounding;
        }
    }
    let mut i = 0;
    while i < dirs.len() {
        if dirs[i] != Direction::Terminator {
            i += 1;
            continue;
        }
        let start = i;
        while i < dirs.len() && dirs[i] == Direction::Terminator {
            i += 1;
        }
        if start
            .checked_sub(1)
            .is_some_and(|j| dirs[j] == Direction::EuropeanNumber)
            || dirs.get(i) == Some(&Direction::EuropeanNumber)
        {
            dirs[start..i].fill(Direction::EuropeanNumber);
        }
    }
    strong = base_dir;
    for dir in &mut dirs {
        match *dir {
            Direction::Left | Direction::Right => strong = *dir,
            Direction::EuropeanNumber if strong == Direction::Left => *dir = Direction::Left,
            Direction::EuropeanSeparator | Direction::CommonSeparator | Direction::Terminator => {
                *dir = Direction::Neutral
            }
            _ => {}
        }
    }
    // Neutral resolution (N1/N2); numeric classes count as right-to-left.
    let strong_dir = |dir| {
        if matches!(dir, Direction::EuropeanNumber | Direction::ArabicNumber) {
            Direction::Right
        } else {
            dir
        }
    };
    let mut prev = base_dir;
    let mut i = 0;
    while i < dirs.len() {
        if dirs[i] != Direction::Neutral {
            prev = strong_dir(dirs[i]);
            i += 1;
            continue;
        }
        let start = i;
        while i < dirs.len() && dirs[i] == Direction::Neutral {
            i += 1;
        }
        let next = dirs.get(i).copied().map(strong_dir).unwrap_or(base_dir);
        dirs[start..i].fill(if prev == next { prev } else { base_dir });
    }
    dirs.into_iter()
        .map(|dir| match (base, dir) {
            (0, Direction::Right) => 1,
            (_, Direction::EuropeanNumber | Direction::ArabicNumber) | (1, Direction::Left) => 2,
            _ => base,
        })
        .collect()
}

pub fn reorder<T>(items: &mut [T], level: impl Fn(&T) -> u8) {
    let highest = items.iter().map(&level).max().unwrap_or(0);
    for threshold in (1..=highest).rev() {
        let mut i = 0;
        while i < items.len() {
            if level(&items[i]) < threshold {
                i += 1;
                continue;
            }
            let start = i;
            while i < items.len() && level(&items[i]) >= threshold {
                i += 1;
            }
            items[start..i].reverse();
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ShapedGlyph {
    pub glyph: u16,
    pub cluster: usize,
    pub cluster_end: usize,
    pub font_index: usize,
    pub level: u8,
    pub advance: f64,
    pub offset_x: f64,
    pub offset_y: f64,
}

pub struct FontFallback<'a> {
    pub primary: &'a Font,
    pub fallback: &'a [&'a Font],
}

impl FontFallback<'_> {
    fn select(&self, ch: char) -> (usize, u16) {
        let glyph = self.primary.glyph_index(ch as u32);
        if glyph != 0 {
            return (0, glyph);
        }
        for (i, font) in self.fallback.iter().enumerate() {
            let glyph = font.glyph_index(ch as u32);
            if glyph != 0 {
                return (i + 1, glyph);
            }
        }
        (0, 0)
    }

    pub fn shape(&self, text: &[char], size: f64, rtl: bool) -> Vec<ShapedGlyph> {
        let levels = bidi_levels(text, rtl);
        let mut out = Vec::new();
        let mut i = 0;
        while i < text.len() {
            let (font_index, glyph) = self.select(text[i]);
            let font = if font_index == 0 {
                self.primary
            } else {
                self.fallback[font_index - 1]
            };
            let script_id = script(text[i]);
            let level = levels[i];
            let mut glyphs = vec![(glyph, i, i + 1)];
            i += 1;
            while i < text.len()
                && script(text[i]) == script_id
                && levels[i] == level
                && text[i] != '\n'
                && text[i - 1] != '\n'
            {
                let (next_font, g) = self.select(text[i]);
                if next_font != font_index {
                    break;
                }
                glyphs.push((g, i, i + 1));
                i += 1;
            }
            font.substitute(script_id.tag(), &mut glyphs);
            let ids: Vec<_> = glyphs.iter().map(|g| g.0).collect();
            let adjustments = font.position(script_id.tag(), &ids);
            let scale = size / f64::from(font.metrics().units_per_em);
            for ((glyph, cluster, cluster_end), a) in glyphs.into_iter().zip(adjustments) {
                out.push(ShapedGlyph {
                    glyph,
                    cluster,
                    cluster_end,
                    font_index,
                    level,
                    advance: (f64::from(font.glyph_metrics(glyph).advance_width)
                        + f64::from(a.advance))
                        * scale,
                    offset_x: f64::from(a.x) * scale,
                    offset_y: f64::from(a.y) * scale,
                });
            }
        }
        out
    }
}
