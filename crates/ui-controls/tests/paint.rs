// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_ui_controls::edit::{
    ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_NOHIDESEL, ES_PASSWORD, Edit,
};
use xenora_ui_controls::listbox::{
    LBS_DISABLENOSCROLL, LBS_MULTIPLESEL, LBS_NOINTEGRALHEIGHT, ListBox, SelectionMode, WS_VSCROLL,
};
use xenora_ui_controls::paint::{
    BUTTON_FACE, BUTTON_SHADOW, CELL_WIDTH, DARK_SHADOW, GRAY_TEXT, HIGHLIGHT, HIGHLIGHT_TEXT,
    Rect, SCROLL_TRACK, Surface, WINDOW, WINDOW_TEXT, draw_button, draw_combo_box, draw_edit,
    draw_edit_control, draw_list_box, draw_scrollbar, draw_static, glyph, text_width,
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

fn make_list(items: &[&[u8]], mode: SelectionMode) -> ListBox {
    let mut list = ListBox::new(mode);
    for item in items {
        assert!(list.add(item.to_vec()) >= 0);
    }
    list
}

#[test]
fn a_list_box_highlights_one_row_and_stops_at_the_bottom_border() {
    let mut list = make_list(&[b"ONE", b"TWO", b"THREE"], SelectionMode::Single);
    assert!(list.set_cursor(1) >= 0);
    let rect = Rect::new(2, 2, 60, 36);
    let mut canvas = surface(70, 40);
    draw_list_box(&mut canvas, rect, &list, true, 0);
    assert_eq!(canvas.pixel(2, 2), Some(BUTTON_SHADOW.rgba()));
    // Row zero text starts at (4, 4); O's left column is empty on top and
    // starts on its second row.
    assert_eq!(canvas.pixel(4, 4), Some(WINDOW.rgba()));
    assert_eq!(canvas.pixel(4, 5), Some(WINDOW_TEXT.rgba()));
    // Row one is selected: the band starts at its row top and the gap after
    // "TWO" stays highlighted.
    assert_eq!(canvas.pixel(3, 11), Some(HIGHLIGHT.rgba()));
    assert_eq!(canvas.pixel(16, 12), Some(HIGHLIGHT.rgba()));
    // T's left column is a full bar, drawn in highlight text.
    assert_eq!(canvas.pixel(4, 12), Some(HIGHLIGHT_TEXT.rgba()));
    // Row two is unselected black text again, and the bottom border holds.
    assert_eq!(canvas.pixel(4, 20), Some(WINDOW_TEXT.rgba()));
    assert_eq!(canvas.pixel(3, 37), Some(BUTTON_SHADOW.rgba()));

    // A disabled box keeps the selection but paints no band and grey text.
    let mut disabled = surface(70, 40);
    draw_list_box(&mut disabled, rect, &list, false, 0);
    assert_eq!(disabled.pixel(3, 11), Some(WINDOW.rgba()));
    assert_eq!(disabled.pixel(4, 12), Some(GRAY_TEXT.rgba()));

    // Eleven inner pixels hold one whole row; the next row is not drawn.
    let mut one = make_list(&[b"ONE", b"TWO"], SelectionMode::Single);
    assert!(one.set_cursor(0) >= 0);
    let mut clipped = surface(70, 20);
    draw_list_box(&mut clipped, Rect::new(2, 2, 60, 13), &one, true, 0);
    assert_eq!(clipped.pixel(3, 3), Some(HIGHLIGHT.rgba()));
    assert_eq!(clipped.pixel(4, 5), Some(HIGHLIGHT_TEXT.rgba()));
    assert_eq!(clipped.pixel(4, 12), Some(WINDOW.rgba()));

    // Exactly eight inner pixels hold one row whose band stops before the
    // border; seven inner pixels hold no whole row.
    let mut single = make_list(&[b"ONE"], SelectionMode::Single);
    assert!(single.set_cursor(0) >= 0);
    let mut exact = surface(70, 20);
    draw_list_box(&mut exact, Rect::new(2, 2, 60, 10), &single, true, 0);
    assert_eq!(exact.pixel(3, 3), Some(HIGHLIGHT.rgba()));
    assert_eq!(exact.pixel(3, 9), Some(HIGHLIGHT.rgba()));
    assert_eq!(exact.pixel(3, 10), Some(WINDOW.rgba()));
    assert_eq!(exact.pixel(3, 11), Some(BUTTON_SHADOW.rgba()));
    let mut tight = surface(70, 20);
    draw_list_box(&mut tight, Rect::new(2, 2, 60, 9), &single, true, 0);
    assert_eq!(tight.pixel(3, 3), Some(WINDOW.rgba()));
    assert_eq!(tight.pixel(3, 9), Some(WINDOW.rgba()));
    assert_eq!(tight.pixel(3, 10), Some(BUTTON_SHADOW.rgba()));

    // ``LBS_NOINTEGRALHEIGHT`` shows the partly visible row, and its band still
    // stops one pixel before the bottom border.
    let mut partial = surface(70, 20);
    draw_list_box(
        &mut partial,
        Rect::new(2, 2, 60, 9),
        &single,
        true,
        LBS_NOINTEGRALHEIGHT,
    );
    assert_eq!(partial.pixel(3, 3), Some(HIGHLIGHT.rgba()));
    assert_eq!(partial.pixel(3, 9), Some(HIGHLIGHT.rgba()));
    assert_eq!(partial.pixel(3, 10), Some(BUTTON_SHADOW.rgba()));
    let mut shortest = surface(70, 20);
    draw_list_box(
        &mut shortest,
        Rect::new(2, 2, 60, 8),
        &single,
        false,
        LBS_NOINTEGRALHEIGHT,
    );
    assert_eq!(shortest.pixel(3, 3), Some(WINDOW.rgba()));
    assert_eq!(shortest.pixel(3, 8), Some(WINDOW.rgba()));
    assert_eq!(shortest.pixel(3, 9), Some(BUTTON_SHADOW.rgba()));
}

#[test]
fn a_multiple_list_box_bands_each_selected_row_before_the_scrollbar() {
    let mut list = make_list(
        &[
            b"ITEM0", b"ITEM1", b"ITEM2", b"ITEM3", b"ITEM4", b"ITEM5", b"ITEM6", b"ITEM7",
            b"ITEM8", b"ITEM9",
        ],
        SelectionMode::Multiple,
    );
    assert!(list.set_selected(1, true) >= 0);
    assert!(list.set_selected(3, true) >= 0);
    assert!(list.set_selected(5, true) >= 0);
    let rect = Rect::new(2, 2, 60, 52);
    let mut canvas = surface(70, 60);
    draw_list_box(&mut canvas, rect, &list, true, LBS_MULTIPLESEL | WS_VSCROLL);
    assert_eq!(canvas.pixel(2, 2), Some(BUTTON_SHADOW.rgba()));
    // Three rows carry bands, each 42 pixels wide and stopping before the bar.
    assert_eq!(canvas.pixel(3, 11), Some(HIGHLIGHT.rgba()));
    assert_eq!(canvas.pixel(44, 11), Some(HIGHLIGHT.rgba()));
    assert_eq!(canvas.pixel(45, 11), Some(BUTTON_SHADOW.rgba()));
    assert_eq!(canvas.pixel(3, 27), Some(HIGHLIGHT.rgba()));
    // The last band stops before the bottom border.
    assert_eq!(canvas.pixel(3, 49), Some(HIGHLIGHT.rgba()));
    assert_eq!(canvas.pixel(3, 50), Some(WINDOW.rgba()));
    assert_eq!(canvas.pixel(3, 53), Some(BUTTON_SHADOW.rgba()));
    // The bar uses the scrollbar chrome; its thumb sits at the track top.
    assert_eq!(canvas.pixel(45, 3), Some(BUTTON_SHADOW.rgba()));
    assert_eq!(canvas.pixel(46, 20), Some(DARK_SHADOW.rgba()));
    assert_eq!(canvas.pixel(50, 24), Some(BUTTON_FACE.rgba()));
    // Below the thumb, the track is still the scrollbar track colour.
    assert_eq!(canvas.pixel(46, 31), Some(SCROLL_TRACK.rgba()));

    // Without ``WS_VSCROLL`` the bands run to the inner edge but never cover
    // the right border.
    let mut plain = surface(70, 60);
    draw_list_box(&mut plain, rect, &list, true, LBS_MULTIPLESEL);
    assert_eq!(plain.pixel(60, 11), Some(HIGHLIGHT.rgba()));
    assert_eq!(plain.pixel(61, 11), Some(BUTTON_SHADOW.rgba()));

    // With ``LBS_DISABLENOSCROLL`` a box whose items fit draws a disabled bar:
    // the track and arrows, but no thumb.
    let short = make_list(&[b"ONE", b"TWO", b"THREE"], SelectionMode::Single);
    let mut disabled = surface(70, 60);
    draw_list_box(
        &mut disabled,
        rect,
        &short,
        true,
        LBS_DISABLENOSCROLL | WS_VSCROLL,
    );
    assert_eq!(disabled.pixel(45, 3), Some(BUTTON_SHADOW.rgba()));
    assert_eq!(disabled.pixel(46, 31), Some(SCROLL_TRACK.rgba()));
    assert_eq!(disabled.pixel(46, 20), Some(SCROLL_TRACK.rgba()));
}

#[test]
fn a_combo_box_centres_its_text_before_the_arrow_field() {
    let mut canvas = surface(60, 24);
    let rect = Rect::new(0, 0, 44, 16);
    draw_combo_box(&mut canvas, rect, b"TWO", true);
    assert_eq!(canvas.pixel(0, 0), Some(BUTTON_SHADOW.rgba()));
    assert_eq!(canvas.pixel(1, 1), Some(BUTTON_FACE.rgba()));
    // Text starts at (3, (16 - 5) / 2) and T's left column is a full bar.
    assert_eq!(canvas.pixel(3, 5), Some(WINDOW_TEXT.rgba()));
    // The arrow field starts 16 pixels before the right border, and its 3x3
    // mark sits in the middle of the fourteen-pixel inner height.
    assert_eq!(canvas.pixel(27, 1), Some(BUTTON_SHADOW.rgba()));
    assert_eq!(canvas.pixel(28, 1), Some(BUTTON_FACE.rgba()));
    assert_eq!(canvas.pixel(34, 7), Some(DARK_SHADOW.rgba()));

    // A disabled box uses COLOR_GRAYTEXT.
    let mut disabled = surface(60, 24);
    draw_combo_box(&mut disabled, rect, b"TWO", false);
    assert_eq!(disabled.pixel(3, 5), Some(GRAY_TEXT.rgba()));

    // Only three four-pixel cells fit before the arrow field.
    let mut narrow = surface(60, 24);
    draw_combo_box(&mut narrow, Rect::new(0, 0, 34, 16), b"ABCD", true);
    assert_eq!(narrow.pixel(7, 5), Some(WINDOW_TEXT.rgba()));
    assert_eq!(narrow.pixel(15, 5), Some(BUTTON_FACE.rgba()));

    // A field shorter than the five-pixel glyph shows no text at all, and a
    // one-pixel-wide arrow field keeps its mark inside the borders.
    let mut short = surface(60, 24);
    draw_combo_box(&mut short, Rect::new(0, 0, 44, 4), b"TWO", true);
    assert_eq!(short.pixel(3, 1), Some(BUTTON_FACE.rgba()));
    let mut thin = surface(60, 24);
    draw_combo_box(&mut thin, Rect::new(0, 0, 3, 8), b"TWO", true);
    assert_eq!(thin.pixel(0, 3), Some(BUTTON_SHADOW.rgba()));
    assert_eq!(thin.pixel(1, 3), Some(DARK_SHADOW.rgba()));
    assert_eq!(thin.pixel(2, 3), Some(BUTTON_SHADOW.rgba()));
}

#[test]
fn edit_paint_scenes_match_the_independent_oracle() {
    let mut caret = surface(100, 32);
    let mut edit = Edit::new(0);
    edit.set_text("AB");
    edit.set_selection(2, 2);
    edit.set_focus(true);
    draw_edit_control(&mut caret, Rect::new(4, 4, 80, 20), &edit, true);
    assert_eq!(
        caret.pixels(),
        include_bytes!("fixtures/edit-caret-scene.rgba")
    );

    let mut chosen = surface(120, 32);
    let mut edit = Edit::new(0);
    edit.set_text("HELLO");
    edit.set_selection(1, 4);
    edit.set_focus(true);
    draw_edit_control(&mut chosen, Rect::new(4, 4, 100, 20), &edit, true);
    assert_eq!(
        chosen.pixels(),
        include_bytes!("fixtures/edit-selection-scene.rgba")
    );

    let mut scrolled = surface(120, 64);
    let mut edit = Edit::new(ES_MULTILINE | ES_AUTOVSCROLL | ES_AUTOHSCROLL);
    edit.set_text("ALPHA\nBRAVO\nCHARLIE\nDELTA");
    edit.set_top_line(2);
    edit.set_left_cell(1);
    draw_edit_control(&mut scrolled, Rect::new(4, 4, 80, 48), &edit, true);
    assert_eq!(
        scrolled.pixels(),
        include_bytes!("fixtures/edit-scroll-scene.rgba")
    );

    let mut masked = surface(100, 32);
    let mut edit = Edit::new(ES_PASSWORD);
    edit.set_text("SECRET");
    edit.set_focus(true);
    draw_edit_control(&mut masked, Rect::new(4, 4, 80, 20), &edit, true);
    assert_eq!(
        masked.pixels(),
        include_bytes!("fixtures/edit-password-scene.rgba")
    );

    let mut multiline = surface(120, 64);
    let mut edit = Edit::new(ES_MULTILINE | ES_AUTOVSCROLL);
    edit.set_text("ONE\nTWO\nTHREE");
    edit.set_selection(4, 8);
    edit.set_focus(true);
    draw_edit_control(&mut multiline, Rect::new(4, 4, 100, 48), &edit, true);
    assert_eq!(
        multiline.pixels(),
        include_bytes!("fixtures/edit-multiline-scene.rgba")
    );

    let mut blurred = surface(120, 32);
    let mut edit = Edit::new(0);
    edit.set_text("HELLO");
    edit.set_selection(1, 4);
    draw_edit_control(&mut blurred, Rect::new(4, 4, 100, 20), &edit, true);
    assert_eq!(
        blurred.pixels(),
        include_bytes!("fixtures/edit-blur-scene.rgba")
    );

    let mut no_hide = surface(120, 32);
    let mut edit = Edit::new(ES_NOHIDESEL);
    edit.set_text("HELLO");
    edit.set_selection(1, 4);
    draw_edit_control(&mut no_hide, Rect::new(4, 4, 100, 20), &edit, true);
    assert_eq!(
        no_hide.pixels(),
        include_bytes!("fixtures/edit-nohidesel-scene.rgba")
    );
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
