// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_render2d::text::{
    TextLayout,
    analysis::{Script, bidi_levels, script},
};
use xenora_render2d::ttf::Font;

const DATA: &[u8] = include_bytes!("../../../fixtures/fonts/xenora-synth.ttf");

#[test]
fn ligature_clusters_and_class_pair_width() {
    let font = Font::parse(DATA).unwrap();
    let l = TextLayout::new(&font, "fi fl ffi To AV", 20.0);
    let glyphs = l.placed_glyphs();
    let ids: Vec<_> = glyphs.iter().map(|g| g.glyph).collect();
    assert_eq!(
        ids,
        vec![
            98,
            1,
            99,
            1,
            100,
            1,
            font.glyph_index('T' as u32),
            font.glyph_index('o' as u32),
            1,
            font.glyph_index('A' as u32),
            font.glyph_index('V' as u32)
        ]
    );
    assert_eq!((glyphs[0].cluster, glyphs[0].cluster_end), (0, 2));
    assert_eq!((glyphs[4].cluster, glyphs[4].cluster_end), (6, 9));
    assert!((glyphs[6].advance - 12.4).abs() < 1e-9);
    assert!((glyphs[7].advance - 14.0).abs() < 1e-9);
    assert!((glyphs[10].advance - 12.8).abs() < 1e-9);
}

#[test]
fn script_and_implicit_bidi_runs() {
    let font = Font::parse(DATA).unwrap();
    let text: Vec<_> = "A אב 12 B".chars().collect();
    assert_eq!(script('A'), Script::Latin);
    assert_eq!(script('字'), Script::Han);
    assert_eq!(script('א'), Script::Hebrew);
    assert_eq!(bidi_levels(&text, false), vec![0, 0, 1, 1, 1, 2, 2, 0, 0]);
    let l = TextLayout::new(&font, "A אב 12 B", 20.0);
    let visual: Vec<_> = l.placed_glyphs().iter().map(|g| g.cluster).collect();
    assert_eq!(visual, vec![0, 1, 5, 6, 4, 3, 2, 7, 8]);
}

#[test]
fn fallback_for_missing_primary_mapping() {
    // Remove the Hebrew segment mappings from a primary copy of the
    // synthetic fixture; the intact font provides the fallback.
    let mut primary = DATA.to_vec();
    let cmap = primary[12..]
        .as_chunks::<16>()
        .0
        .iter()
        .find(|r| r[..4] == *b"cmap")
        .unwrap();
    let offset = u32::from_be_bytes(cmap[8..12].try_into().unwrap()) as usize + 12;
    let seg2 = u16::from_be_bytes(primary[offset + 6..offset + 8].try_into().unwrap()) as usize;
    let n = seg2 / 2;
    let starts = offset + 14 + seg2 + 2;
    let ranges = starts + seg2 * 2;
    let segment = (0..n)
        .find(|&i| {
            u16::from_be_bytes(
                primary[starts + i * 2..starts + i * 2 + 2]
                    .try_into()
                    .unwrap(),
            ) == 0x05d0
        })
        .unwrap();
    let range_pos = ranges + segment * 2;
    let glyph_offset = u16::from_be_bytes(primary[range_pos..range_pos + 2].try_into().unwrap())
        as usize
        + range_pos;
    primary[glyph_offset..glyph_offset + 4].fill(0);
    let primary = Font::parse(&primary).unwrap();
    let fallback = Font::parse(DATA).unwrap();
    assert_eq!(primary.glyph_index('א' as u32), 0);
    let mut l = TextLayout::new(&primary, "Aאב", 20.0);
    l.fallback_fonts.push(&fallback);
    let glyphs = l.placed_glyphs();
    assert_eq!(
        glyphs.iter().map(|g| g.font_index).collect::<Vec<_>>(),
        vec![0, 1, 1]
    );
    assert_eq!(
        glyphs.iter().map(|g| g.glyph).collect::<Vec<_>>(),
        vec![primary.glyph_index('A' as u32), 102, 101]
    );
}
