// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_ui_controls::paint::{
    BUTTON_FACE, BUTTON_SHADOW, CELL_WIDTH, DARK_SHADOW, HIGHLIGHT, HIGHLIGHT_TEXT, Rect,
    SCROLL_TRACK, Surface, WINDOW, WINDOW_TEXT, draw_button, draw_edit, draw_scrollbar,
    draw_static, glyph, text_width,
};
use xenora_ui_controls::scroll::{Orientation, ScrollBar};

fn surface(width: u32, height: u32) -> Surface {
    let mut surface = Surface::new(width, height).unwrap();
    surface.fill_rect(Rect::new(0, 0, width as i32, height as i32), WINDOW);
    surface
}

#[test]
fn a_surface_refuses_zero_and_oversized_edges() {
    assert!(Surface::new(0, 10).is_none());
    assert!(Surface::new(10, 0).is_none());
    assert!(Surface::new(4097, 1).is_none());
    assert!(Surface::new(1, 4097).is_none());
    assert!(Surface::new(10, 10).is_some());
}

#[test]
fn filling_clips_to_the_surface() {
    let mut surface = Surface::new(4, 3).unwrap();
    // The rectangle covers x = -2..1 and y = -2..1, so only the first two
    // pixels of each row lie on the four-pixel-wide surface.
    surface.fill_rect(Rect::new(-2, -2, 4, 4), WINDOW_TEXT);
    assert_eq!(surface.pixel(0, 0), Some([0, 0, 0, 255]));
    assert_eq!(surface.pixel(1, 1), Some([0, 0, 0, 255]));
    assert_eq!(surface.pixel(2, 2), Some([0, 0, 0, 0]));
    assert_eq!(surface.pixel(2, 0), Some([0, 0, 0, 0]));
    assert_eq!(surface.pixel(3, 2), Some([0, 0, 0, 0]));
    assert_eq!(surface.pixel(-1, 0), None);
    assert_eq!(surface.pixel(0, 3), None);
}

#[test]
fn the_font_draws_columns_and_folds_case() {
    let mut surface = surface(16, 8);
    surface.draw_text(1, 1, b"Hello", WINDOW_TEXT);
    // H is columns 0x1F, 0x04, 0x1F: the left column has five pixels.
    assert_eq!(surface.pixel(1, 1), Some([0, 0, 0, 255]));
    assert_eq!(surface.pixel(1, 5), Some([0, 0, 0, 255]));
    assert_eq!(surface.pixel(2, 1), Some([255, 255, 255, 255]));
    // E at cell three starts at x = 1 + 3 * 4.
    assert_eq!(surface.pixel(1 + 3 * CELL_WIDTH, 1), Some([0, 0, 0, 255]));
    assert_eq!(text_width(b""), 0);
    assert_eq!(text_width(b"AB"), 7);
    assert_eq!(glyph('a'), glyph('A'));
    assert_eq!(glyph('\u{00e9}'), None);
}

#[test]
fn a_static_draws_its_text_one_pixel_in() {
    let mut surface = surface(30, 12);
    draw_static(&mut surface, Rect::new(0, 0, 30, 12), b"A", true);
    // A's left column starts at the second row of the cell.
    assert_eq!(surface.pixel(1, 1), Some(WINDOW.rgba()));
    assert_eq!(surface.pixel(1, 2), Some(WINDOW_TEXT.rgba()));
    assert_eq!(surface.pixel(1, 5), Some(WINDOW_TEXT.rgba()));
}

#[test]
fn a_button_centres_checked_text_inside_its_shadow_border() {
    let mut surface = surface(60, 30);
    let rect = Rect::new(5, 5, 48, 20);
    draw_button(&mut surface, rect, b"OK", true, true);
    assert_eq!(surface.pixel(5, 5), Some(BUTTON_SHADOW.rgba()));
    assert_eq!(surface.pixel(6, 6), Some(DARK_SHADOW.rgba()));
    // "OK" is seven pixels wide: x = 5 + (48 - 7) / 2 = 25, y = 5 + 7 = 12.
    // The O glyph's left column starts two rows down.
    assert_eq!(surface.pixel(25, 14), Some(WINDOW_TEXT.rgba()));
    assert_eq!(surface.pixel(25, 12), Some(BUTTON_FACE.rgba()));
    // The first cell of K stands at x = 29 and its left column spans all rows.
    assert_eq!(surface.pixel(29, 12), Some(WINDOW_TEXT.rgba()));
}

#[test]
fn an_edit_highlights_the_selected_cells() {
    let mut surface = surface(60, 20);
    let rect = Rect::new(2, 2, 50, 16);
    draw_edit(&mut surface, rect, b"Item", (0, 2), true);
    assert_eq!(surface.pixel(2, 2), Some(BUTTON_SHADOW.rgba()));
    // The selected I starts at (5, 5); its middle column is a full bar.
    assert_eq!(surface.pixel(6, 5), Some(HIGHLIGHT_TEXT.rgba()));
    // The gap between the I and the T stays highlighted.
    assert_eq!(surface.pixel(4 + 5 + 3, 5), Some(HIGHLIGHT.rgba()));
    // The unselected T at cell two starts at x = 5 + 8, its top bar is black.
    assert_eq!(
        surface.pixel(5 + 2 * CELL_WIDTH + 1, 5),
        Some(WINDOW_TEXT.rgba())
    );
}

#[test]
fn a_scrollbar_thumb_follows_the_position_and_page() {
    let mut bar = ScrollBar::new();
    assert!(bar.set_range(0, 100, 10));
    assert_eq!(bar.set_position(50), 50);
    let mut surface = surface(20, 100);
    let rect = Rect::new(2, 2, 16, 96);
    draw_scrollbar(&mut surface, rect, &bar, true);
    assert_eq!(surface.pixel(3, 3), Some(BUTTON_FACE.rgba()));
    // The arrow mark is a 3x3 square at the middle of the sixteen-pixel box.
    assert_eq!(surface.pixel(10, 10), Some(DARK_SHADOW.rgba()));
    let track = xenora_ui_controls::paint::scrollbar_track(rect);
    // The renderer lets the thumb travel between the two arrow boxes.
    let travel = xenora_ui_controls::scroll::TrackRect {
        x: track.x,
        y: track.y + 16,
        width: track.width,
        height: track.height - 32,
    };
    let (_, thumb_y, _, thumb_height) = bar.thumb_rect(travel, Orientation::Vertical).unwrap();
    // The travel area is 19..80 (62 high) between the arrow boxes:
    // 62 * 10 / 101 = 6, raised to the 8-pixel minimum; 54 * 50 / 91 = 29.
    assert_eq!((thumb_y, thumb_height), (48, 8));
    assert_eq!(surface.pixel(8, thumb_y), Some(DARK_SHADOW.rgba()));
    assert_eq!(surface.pixel(8, thumb_y + 4), Some(BUTTON_FACE.rgba()));
    assert_eq!(surface.pixel(8, thumb_y + 12), Some(SCROLL_TRACK.rgba()));
    // A range with no span shows no thumb, only the track.
    let mut flat = ScrollBar::new();
    assert!(flat.set_range(0, 0, 0));
    draw_scrollbar(&mut surface, rect, &flat, true);
    assert_eq!(surface.pixel(8, 50), Some(SCROLL_TRACK.rgba()));
}

#[test]
fn every_documented_glyph_matches_the_independent_chart() {
    // The Python oracle writes this chart from its own 3x5 table, so a wrong
    // shape or a missing character fails here even when the scene letters pass.
    let chart = include_str!("fixtures/font-chart.txt");
    let mut checked = 0;
    for line in chart.lines() {
        let mut fields = line.split_whitespace();
        let code = u32::from_str_radix(fields.next().expect("code point"), 16).unwrap();
        let expected = [
            u8::from_str_radix(fields.next().expect("column 0"), 16).unwrap(),
            u8::from_str_radix(fields.next().expect("column 1"), 16).unwrap(),
            u8::from_str_radix(fields.next().expect("column 2"), 16).unwrap(),
        ];
        let character = char::from_u32(code).expect("character");
        assert_eq!(glyph(character), Some(expected), "U+{code:04X}");
        checked += 1;
    }
    assert_eq!(checked, 43);
    assert_eq!(glyph('\u{00e9}'), None);
}
