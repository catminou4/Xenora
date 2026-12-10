// SPDX-License-Identifier: GPL-3.0-or-later

//! A deterministic RGBA surface, a 3x5 bitmap font and the documented chrome
//! of the system controls.
//!
//! Everything here is integer-only. There is no anti-aliasing, no font
//! shaping, no theme and no host graphics call: [`Surface`] is a vector of
//! bytes that a caller can compare pixel by pixel. The colours are the
//! documented Windows system colours (`COLOR_WINDOW`, `COLOR_BTNFACE`,
//! `COLOR_BTNSHADOW`, `COLOR_3DDKSHADOW`, `COLOR_GRAYTEXT`) expressed as
//! fixed RGBA values.
//!
//! The bitmap font has upper-case shapes only. A lower-case letter is drawn
//! with its upper-case shape, and a character outside the table is skipped
//! while its cell keeps the advance. The glyph table covers `A` to `Z`, the
//! digits, the space and the punctuation `.`, `!`, `?`, `-`, `:` and `&`.
//! Microsoft documents the control colours in
//! [`SetSysColors`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setsyscolors)
//! and the static, button and edit control references.

use crate::edit::{EDIT_CELL_WIDTH, EDIT_LINE_HEIGHT, Edit, EditAlignment};
use crate::listbox::{
    ITEM_HEIGHT, LBS_DISABLENOSCROLL, LBS_NOINTEGRALHEIGHT, ListBox, SCROLLBAR_WIDTH, WS_VSCROLL,
};
use crate::scroll::{Orientation, ScrollBar, TrackRect};

/// Width of one character cell in pixels, including the one-pixel gap.
pub const CELL_WIDTH: i32 = 4;
/// Height of one glyph bitmap.
pub const GLYPH_HEIGHT: i32 = 5;
/// Largest surface edge in pixels.
pub const MAX_SURFACE_EDGE: u32 = 4096;
/// Largest surface in bytes.
pub const MAX_SURFACE_BYTES: usize = 16 * 1024 * 1024;

/// An opaque 8-bit colour, stored as RGBA bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// The RGBA bytes this colour writes on a surface.
    pub const fn rgba(self) -> [u8; 4] {
        [self.r, self.g, self.b, 255]
    }
}

/// `COLOR_WINDOW`.
pub const WINDOW: Color = Color::rgb(255, 255, 255);
/// `COLOR_WINDOWTEXT`.
pub const WINDOW_TEXT: Color = Color::rgb(0, 0, 0);
/// `COLOR_BTNFACE`.
pub const BUTTON_FACE: Color = Color::rgb(240, 240, 240);
/// `COLOR_BTNSHADOW`.
pub const BUTTON_SHADOW: Color = Color::rgb(160, 160, 160);
/// `COLOR_3DDKSHADOW`.
pub const DARK_SHADOW: Color = Color::rgb(105, 105, 105);
/// `COLOR_GRAYTEXT`.
pub const GRAY_TEXT: Color = Color::rgb(109, 109, 109);
/// `COLOR_HIGHLIGHT`, a Xenora constant, not a claim about a Windows theme.
pub const HIGHLIGHT: Color = Color::rgb(0, 120, 215);
/// The text colour on a highlighted selection.
pub const HIGHLIGHT_TEXT: Color = Color::rgb(255, 255, 255);
/// `COLOR_3DLIGHT`, used as the scrollbar track.
pub const SCROLL_TRACK: Color = Color::rgb(227, 227, 227);
/// Width of a combo box's drop-down arrow field.
pub const COMBO_ARROW_WIDTH: i32 = 16;

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// An offscreen RGBA surface.
///
/// Every pixel starts transparent black, alpha 0. [`Self::new`] refuses a zero
/// or oversized edge, so a caller cannot allocate an unbounded buffer from
/// guest data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Surface {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Surface {
    pub fn new(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 || width > MAX_SURFACE_EDGE || height > MAX_SURFACE_EDGE {
            return None;
        }
        let bytes = usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?;
        if bytes > MAX_SURFACE_BYTES {
            return None;
        }
        Some(Self {
            width,
            height,
            pixels: vec![0; bytes],
        })
    }

    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The RGBA bytes of one pixel, or `None` outside the surface.
    pub fn pixel(&self, x: i32, y: i32) -> Option<[u8; 4]> {
        if x < 0 || y < 0 || x as u32 >= self.width || y as u32 >= self.height {
            return None;
        }
        let offset = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels
            .get(offset..offset + 4)
            .map(|bytes| [bytes[0], bytes[1], bytes[2], bytes[3]])
    }

    /// Fill the part of `rect` that lies inside the surface.
    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        let left = rect.x.max(0);
        let top = rect.y.max(0);
        // Guest rectangles can reach i32::MAX; saturate so a paint never panics.
        let right = rect.x.saturating_add(rect.width).min(self.width as i32);
        let bottom = rect.y.saturating_add(rect.height).min(self.height as i32);
        if left >= right || top >= bottom {
            return;
        }
        let pixel = color.rgba();
        for y in top..bottom {
            let start = (y as usize * self.width as usize + left as usize) * 4;
            let end = (y as usize * self.width as usize + right as usize) * 4;
            for chunk in self.pixels[start..end].as_chunks_mut::<4>().0 {
                chunk.copy_from_slice(&pixel);
            }
        }
    }

    /// Draw one pixel when it lies inside the surface.
    pub fn set_pixel(&mut self, x: i32, y: i32, color: Color) {
        if x < 0 || y < 0 || x as u32 >= self.width || y as u32 >= self.height {
            return;
        }
        let offset = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels[offset..offset + 4].copy_from_slice(&color.rgba());
    }

    /// Draw `text` with the top-left of the first cell at `(x, y)`.
    pub fn draw_text(&mut self, x: i32, y: i32, text: &[u8], color: Color) {
        for (index, byte) in text.iter().enumerate() {
            let cell = x.saturating_add((index as i32).saturating_mul(CELL_WIDTH));
            self.draw_glyph(cell, y, *byte, color);
        }
    }

    /// Draw one glyph bitmap, skipping characters without a glyph.
    pub fn draw_glyph(&mut self, x: i32, y: i32, byte: u8, color: Color) {
        let Some(columns) = glyph(byte as char) else {
            return;
        };
        for (column, bits) in columns.iter().enumerate() {
            for row in 0..GLYPH_HEIGHT {
                if bits & (1 << row) != 0 {
                    self.set_pixel(
                        x.saturating_add(column as i32),
                        y.saturating_add(row),
                        color,
                    );
                }
            }
        }
    }

    /// Draw a one-pixel border inside `rect`.
    pub fn stroke_rect(&mut self, rect: Rect, color: Color) {
        if rect.width <= 0 || rect.height <= 0 {
            return;
        }
        self.fill_rect(Rect::new(rect.x, rect.y, rect.width, 1), color);
        self.fill_rect(
            Rect::new(
                rect.x,
                rect.y.saturating_add(rect.height).saturating_sub(1),
                rect.width,
                1,
            ),
            color,
        );
        self.fill_rect(Rect::new(rect.x, rect.y, 1, rect.height), color);
        self.fill_rect(
            Rect::new(
                rect.x.saturating_add(rect.width).saturating_sub(1),
                rect.y,
                1,
                rect.height,
            ),
            color,
        );
    }
}

/// The width in pixels of `text`: one four-pixel cell per byte, minus the gap.
pub fn text_width(text: &[u8]) -> i32 {
    if text.is_empty() {
        0
    } else {
        i32::try_from(text.len())
            .unwrap_or(i32::MAX)
            .saturating_mul(CELL_WIDTH)
            .saturating_sub(1)
    }
}

/// The 3x5 glyph of one character, or `None` when the font has no shape.
///
/// Each byte is one column; bit 0 is the top row. Lower-case letters use the
/// upper-case shape.
pub fn glyph(character: char) -> Option<[u8; 3]> {
    let upper = character.to_ascii_uppercase();
    Some(match upper {
        ' ' => [0x00, 0x00, 0x00],
        'A' => [0x1e, 0x05, 0x1e],
        'B' => [0x1f, 0x15, 0x0a],
        'C' => [0x0e, 0x11, 0x11],
        'D' => [0x1f, 0x11, 0x0e],
        'E' => [0x1f, 0x15, 0x11],
        'F' => [0x1f, 0x05, 0x01],
        'G' => [0x0e, 0x11, 0x1d],
        'H' => [0x1f, 0x04, 0x1f],
        'I' => [0x11, 0x1f, 0x11],
        'J' => [0x08, 0x10, 0x0f],
        'K' => [0x1f, 0x04, 0x1b],
        'L' => [0x1f, 0x10, 0x10],
        'M' => [0x1f, 0x06, 0x1f],
        'N' => [0x1f, 0x02, 0x1f],
        'O' => [0x0e, 0x11, 0x0e],
        'P' => [0x1f, 0x05, 0x02],
        'Q' => [0x0e, 0x11, 0x1b],
        'R' => [0x1f, 0x05, 0x1a],
        'S' => [0x06, 0x11, 0x09],
        'T' => [0x01, 0x1f, 0x01],
        'U' => [0x0f, 0x10, 0x0f],
        'V' => [0x07, 0x18, 0x07],
        'W' => [0x1f, 0x0c, 0x1f],
        'X' => [0x1b, 0x04, 0x1b],
        'Y' => [0x03, 0x1c, 0x03],
        'Z' => [0x19, 0x15, 0x13],
        '0' => [0x1f, 0x0e, 0x1f],
        '1' => [0x11, 0x0f, 0x10],
        '2' => [0x19, 0x15, 0x13],
        '3' => [0x11, 0x15, 0x1b],
        '4' => [0x07, 0x04, 0x1f],
        '5' => [0x17, 0x15, 0x09],
        '6' => [0x1e, 0x15, 0x1d],
        '7' => [0x01, 0x1d, 0x03],
        '8' => [0x1f, 0x15, 0x1f],
        '9' => [0x17, 0x05, 0x1f],
        '.' => [0x00, 0x00, 0x10],
        ':' => [0x00, 0x0a, 0x00],
        '-' => [0x00, 0x04, 0x00],
        '!' => [0x00, 0x17, 0x00],
        '?' => [0x02, 0x15, 0x02],
        '&' => [0x0a, 0x15, 0x0a],
        _ => return None,
    })
}

/// Draw the client area of a static control: text only, on the background the
/// caller already filled. A disabled control uses `COLOR_GRAYTEXT`.
pub fn draw_static(surface: &mut Surface, rect: Rect, text: &[u8], enabled: bool) {
    let color = if enabled { WINDOW_TEXT } else { GRAY_TEXT };
    surface.draw_text(
        rect.x.saturating_add(1),
        rect.y.saturating_add(1),
        text,
        color,
    );
}

/// Draw a button: face, one-pixel shadow border, optional sunken inner edge,
/// and centred text. Only the checked state has a visible effect.
pub fn draw_button(surface: &mut Surface, rect: Rect, text: &[u8], checked: bool, enabled: bool) {
    surface.fill_rect(rect, BUTTON_FACE);
    surface.stroke_rect(rect, BUTTON_SHADOW);
    if checked {
        surface.fill_rect(
            Rect::new(
                rect.x.saturating_add(1),
                rect.y.saturating_add(1),
                rect.width.saturating_sub(2),
                1,
            ),
            DARK_SHADOW,
        );
        surface.fill_rect(
            Rect::new(
                rect.x.saturating_add(1),
                rect.y.saturating_add(1),
                1,
                rect.height.saturating_sub(2),
            ),
            DARK_SHADOW,
        );
    }
    let color = if enabled { WINDOW_TEXT } else { GRAY_TEXT };
    let width = text_width(text);
    let x = rect.x.saturating_add((rect.width - width).max(0) / 2);
    let y = rect
        .y
        .saturating_add((rect.height - GLYPH_HEIGHT).max(0) / 2);
    surface.draw_text(x, y, text, color);
}

/// Draw an edit control: white client, one-pixel border, text at (3, 3) and a
/// highlight over the selected cells. The selection is a byte range already
/// clamped by the caller's [`crate::edit::EditBuffer`].
pub fn draw_edit(
    surface: &mut Surface,
    rect: Rect,
    text: &[u8],
    selection: (usize, usize),
    enabled: bool,
) {
    surface.fill_rect(rect, WINDOW);
    surface.stroke_rect(rect, BUTTON_SHADOW);
    let left = rect.x.saturating_add(3);
    let top = rect.y.saturating_add(3);
    let (start, end) = selection;
    for (index, byte) in text.iter().enumerate() {
        let cell = Rect::new(
            left.saturating_add((index as i32).saturating_mul(CELL_WIDTH)),
            top,
            CELL_WIDTH,
            GLYPH_HEIGHT,
        );
        let selected = index >= start && index < end;
        if selected {
            surface.fill_rect(cell, HIGHLIGHT);
        }
        let color = if !enabled {
            GRAY_TEXT
        } else if selected {
            HIGHLIGHT_TEXT
        } else {
            WINDOW_TEXT
        };
        surface.draw_glyph(cell.x, cell.y, *byte, color);
    }
}

const PASSWORD_MASK_GLYPH: [u8; 3] = [0x02, 0x07, 0x02];

/// Draw one password mask cell. A custom `EM_SETPASSWORDCHAR` uses its own
/// glyph when the chart has one; otherwise the control draws the star.
fn draw_mask(surface: &mut Surface, x: i32, y: i32, mask: char, color: Color) {
    let columns = glyph(mask).unwrap_or(PASSWORD_MASK_GLYPH);
    for (column, bits) in columns.iter().enumerate() {
        for row in 0..GLYPH_HEIGHT {
            if bits & (1 << row) != 0 {
                surface.set_pixel(
                    x.saturating_add(column as i32),
                    y.saturating_add(row),
                    color,
                );
            }
        }
    }
}

/// Draw an edit control from its model: white client, one-pixel shadow border,
/// eight-pixel lines and four-pixel cells.
///
/// An enabled, focused control draws a selected range as filled cells with
/// highlight text; `ES_NOHIDESEL` keeps that fill when the control loses
/// focus, and without it a blur hides the selection. Text is clipped to the
/// client and to the horizontal cell window; a disabled control uses
/// `COLOR_GRAYTEXT`, draws no selection and no caret. Password text draws one
/// mask per stored unit. A focused control draws a one-pixel caret at the
/// caret cell, even while a selection exists.
///
/// `ES_LEFT`, `ES_CENTER` and `ES_RIGHT` align each line in the inner width.
/// A single-line control shows line zero; a multi-line control starts at its
/// stored top line. No wrapping is modelled: each `\n` starts a new row.
pub fn draw_edit_control(surface: &mut Surface, rect: Rect, edit: &Edit, enabled: bool) {
    surface.fill_rect(rect, WINDOW);
    surface.stroke_rect(rect, BUTTON_SHADOW);
    if rect.width <= 2 || rect.height <= 2 {
        return;
    }
    let left = rect.x.saturating_add(3);
    let top = rect.y.saturating_add(3);
    let inner_right = rect.x.saturating_add(rect.width).saturating_sub(2);
    let inner_bottom = rect.y.saturating_add(rect.height).saturating_sub(1);
    let content_width = (rect.width - 6).max(0);
    let columns = usize::try_from(content_width / EDIT_CELL_WIDTH).unwrap_or(0);
    let (selection_start, selection_end) = edit.selection();
    // Microsoft documents that the selection hides when the control loses
    // focus unless ES_NOHIDESEL is set, and a focused control shows its caret
    // even while a selection exists.
    let show_selection = enabled && (edit.focused() || edit.style().no_hide_selection);
    let show_caret = enabled && edit.focused();
    let password = if edit.style().multiline {
        None
    } else {
        edit.password_char()
    };
    let alignment = edit.style().alignment;
    let line_count = edit.line_count();
    let top_line = edit.top_line().min(line_count.saturating_sub(1));
    for line in top_line..line_count {
        let line_top = top.saturating_add((line - top_line) as i32 * EDIT_LINE_HEIGHT);
        if line_top.saturating_add(GLYPH_HEIGHT) > inner_bottom {
            break;
        }
        let line_start = edit.line_start(line);
        let line_end = edit.line_end(line);
        let line_length = line_end.saturating_sub(line_start);
        let skipped = edit.left_cell().min(line_length);
        let visible = line_length.saturating_sub(skipped).min(columns);
        let text_width = if visible == 0 {
            0
        } else {
            (visible as i32 * EDIT_CELL_WIDTH).saturating_sub(1)
        };
        let base = match alignment {
            EditAlignment::Left => left,
            EditAlignment::Center => left.saturating_add((content_width - text_width).max(0) / 2),
            EditAlignment::Right => left.saturating_add((content_width - text_width).max(0)),
        };
        for index in line_start + skipped..line_end {
            let column = index.saturating_sub(line_start).saturating_sub(skipped);
            if column >= columns {
                break;
            }
            let cell_x = base.saturating_add((column as i32).saturating_mul(EDIT_CELL_WIDTH));
            if cell_x.saturating_add(EDIT_CELL_WIDTH) > inner_right {
                break;
            }
            let selected = index >= selection_start && index < selection_end;
            let visible_selection = selected && show_selection;
            if visible_selection {
                surface.fill_rect(
                    Rect::new(cell_x, line_top, EDIT_CELL_WIDTH, GLYPH_HEIGHT),
                    HIGHLIGHT,
                );
            }
            let ink = if !enabled {
                GRAY_TEXT
            } else if visible_selection {
                HIGHLIGHT_TEXT
            } else {
                WINDOW_TEXT
            };
            if let Some(mask) = password {
                draw_mask(surface, cell_x, line_top, mask, ink);
            } else {
                let unit = edit.units()[index];
                let character = char::from_u32(u32::from(unit)).unwrap_or('?');
                let byte = if u32::from(character) <= u32::from(u8::MAX) {
                    character as u8
                } else {
                    b'?'
                };
                surface.draw_glyph(cell_x, line_top, byte, ink);
            }
        }
        if show_caret && edit.line_of(edit.caret()) == line {
            let column = edit
                .caret()
                .saturating_sub(line_start)
                .saturating_sub(skipped);
            if column <= columns {
                let caret_x = base.saturating_add((column as i32).saturating_mul(EDIT_CELL_WIDTH));
                if caret_x < inner_right {
                    surface.fill_rect(Rect::new(caret_x, line_top, 1, GLYPH_HEIGHT), WINDOW_TEXT);
                }
            }
        }
    }
}

/// Draw a vertical scrollbar: track, two sixteen-pixel arrow boxes with a 3x3
/// mark, and a thumb whose rectangle comes from [`ScrollBar::thumb_rect`].
/// A disabled bar keeps its track and arrows but draws no thumb.
pub fn draw_scrollbar(surface: &mut Surface, rect: Rect, bar: &ScrollBar, enabled: bool) {
    surface.fill_rect(rect, SCROLL_TRACK);
    surface.stroke_rect(rect, BUTTON_SHADOW);
    let inner = scrollbar_track(rect);
    if inner.width < 3 || inner.height < 32 {
        return;
    }
    for box_top in [inner.y, inner.y + inner.height - 16] {
        let arrow = Rect::new(inner.x, box_top, inner.width, 16);
        surface.fill_rect(arrow, BUTTON_FACE);
        let mark = Rect::new(
            arrow.x.saturating_add(arrow.width / 2).saturating_sub(1),
            arrow.y.saturating_add(16 / 2).saturating_sub(1),
            3,
            3,
        );
        surface.fill_rect(mark, DARK_SHADOW);
    }
    // The thumb travels between the two arrow boxes, never inside them.
    let travel = TrackRect {
        x: inner.x,
        y: inner.y.saturating_add(16),
        width: inner.width,
        height: inner.height.saturating_sub(32),
    };
    if !enabled {
        return;
    }
    let Some((x, y, width, height)) = bar.thumb_rect(travel, Orientation::Vertical) else {
        return;
    };
    let thumb = Rect::new(x, y, width, height);
    surface.fill_rect(thumb, BUTTON_FACE);
    surface.stroke_rect(thumb, DARK_SHADOW);
}

/// The inner track rectangle a scrollbar control paints into, inside the
/// one-pixel border and including the two arrow boxes.
pub fn scrollbar_track(rect: Rect) -> TrackRect {
    TrackRect {
        x: rect.x + 1,
        y: rect.y + 1,
        width: (rect.width - 2).max(0),
        height: (rect.height - 2).max(0),
    }
}

/// Draw a list box from its model: white client, one-pixel shadow border and
/// one eight-pixel row per visible item, starting at the model's top index.
///
/// A selected row gets a highlight band above the bottom border and never over
/// the side borders or the scrollbar. Text is clipped to the text area and is
/// skipped on a partial last row that cannot hold a glyph. A disabled box uses
/// `COLOR_GRAYTEXT` and draws no band.
///
/// A vertical scrollbar is painted only with `WS_VSCROLL`; it appears when the
/// items overflow, or disabled when `LBS_DISABLENOSCROLL` is set and they fit.
/// The bar uses the same thumb arithmetic as the scrollbar control.
pub fn draw_list_box(surface: &mut Surface, rect: Rect, list: &ListBox, enabled: bool, style: u32) {
    surface.fill_rect(rect, WINDOW);
    surface.stroke_rect(rect, BUTTON_SHADOW);
    if rect.width <= 2 || rect.height <= 2 {
        return;
    }
    let inner_width = rect.width - 2;
    let inner_height = rect.height - 2;
    let no_integral_height = style & LBS_NOINTEGRALHEIGHT != 0;
    let visible = ListBox::visible_count(inner_height, no_integral_height);
    let overflow = list.len() > visible;
    let show_scrollbar = style & WS_VSCROLL != 0 && (overflow || style & LBS_DISABLENOSCROLL != 0);
    let bar_width = if show_scrollbar {
        SCROLLBAR_WIDTH.min(inner_width)
    } else {
        0
    };
    let text_width = inner_width - bar_width;
    let text_left = rect.x.saturating_add(2);
    let columns = usize::try_from((text_width.saturating_sub(1)).max(0) / CELL_WIDTH).unwrap_or(0);
    let inner_bottom = rect.y.saturating_add(rect.height).saturating_sub(1);
    let top = list.top_for(visible);
    for row in 0..visible {
        let index = top as usize + row;
        if index >= list.len() {
            break;
        }
        let row_top = rect
            .y
            .saturating_add(1)
            .saturating_add((row as i32).saturating_mul(ITEM_HEIGHT));
        // The band stops before the bottom border, including a partial row.
        let band_height = (inner_bottom - row_top).clamp(0, ITEM_HEIGHT - 1);
        if band_height <= 0 {
            break;
        }
        let selected = list.is_selected(index);
        if enabled && selected {
            surface.fill_rect(
                Rect::new(
                    rect.x.saturating_add(1),
                    row_top,
                    text_width.max(0),
                    band_height,
                ),
                HIGHLIGHT,
            );
        }
        let text_top = row_top.saturating_add(1);
        if text_top.saturating_add(GLYPH_HEIGHT) > inner_bottom {
            continue;
        }
        let ink = if !enabled {
            GRAY_TEXT
        } else if selected {
            HIGHLIGHT_TEXT
        } else {
            WINDOW_TEXT
        };
        let item = list.item(index).unwrap_or(&[]);
        surface.draw_text(text_left, text_top, &item[..item.len().min(columns)], ink);
    }
    if show_scrollbar {
        let bar_rect = Rect::new(
            rect.x
                .saturating_add(rect.width)
                .saturating_sub(1)
                .saturating_sub(bar_width),
            rect.y.saturating_add(1),
            bar_width,
            inner_height,
        );
        let bar = list.scrollbar(inner_height, no_integral_height);
        draw_scrollbar(surface, bar_rect, &bar, enabled && overflow);
    }
}

/// Draw a combo box: face client, one-pixel shadow border, one sixteen-pixel
/// drop-down field at the right with a 3x3 mark, and the selected text
/// vertically centred at the left. The drop-down list and the editable field
/// of the drop-down style are not modelled, and the list never opens.
///
/// Text is clipped before the arrow field. A disabled box uses
/// `COLOR_GRAYTEXT`.
pub fn draw_combo_box(surface: &mut Surface, rect: Rect, text: &[u8], enabled: bool) {
    surface.fill_rect(rect, BUTTON_FACE);
    surface.stroke_rect(rect, BUTTON_SHADOW);
    if rect.width <= 2 || rect.height <= 2 {
        return;
    }
    let arrow_width = COMBO_ARROW_WIDTH.min(rect.width.saturating_sub(2));
    let arrow_x = rect
        .x
        .saturating_add(rect.width)
        .saturating_sub(1)
        .saturating_sub(arrow_width);
    let arrow_y = rect.y.saturating_add(1);
    let arrow_height = rect.height.saturating_sub(2);
    // One shadow line separates the text field from the arrow field.
    surface.fill_rect(Rect::new(arrow_x, arrow_y, 1, arrow_height), BUTTON_SHADOW);
    // The mark is centred but never wider than a narrow arrow field, so it
    // cannot spill onto a border.
    let mark_width = 3.min(arrow_width);
    let mark_height = 3.min(arrow_height);
    let mark_x = arrow_x
        .saturating_add(arrow_width / 2)
        .saturating_sub(mark_width / 2);
    let mark_y = arrow_y
        .saturating_add(arrow_height / 2)
        .saturating_sub(mark_height / 2);
    surface.fill_rect(
        Rect::new(mark_x, mark_y, mark_width, mark_height),
        DARK_SHADOW,
    );
    let left = rect.x.saturating_add(3);
    let columns = usize::try_from((arrow_x.saturating_sub(left)).max(0) / CELL_WIDTH).unwrap_or(0);
    // The glyph must fit the inner height; a shorter field shows no text.
    if arrow_height < GLYPH_HEIGHT {
        return;
    }
    let y = arrow_y.saturating_add((arrow_height - GLYPH_HEIGHT) / 2);
    let ink = if enabled { WINDOW_TEXT } else { GRAY_TEXT };
    surface.draw_text(left, y, &text[..text.len().min(columns)], ink);
}
