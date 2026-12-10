// SPDX-License-Identifier: GPL-3.0-or-later

//! Edit control state: a bounded text buffer, `ES_*` styles, caret, selection,
//! clipboard editing and deterministic line layout.
//!
//! Positions are UTF-16 code units, as `EM_SETSEL` and `EM_GETSEL` use them,
//! and the caret never stops between the two halves of a surrogate pair.
//! Horizontal movement follows the left and right arrow keys; this model has
//! no line layout, so vertical movement is not part of it.
//!
//! Microsoft documents the control contract in
//! [Edit Control Text Operations](https://learn.microsoft.com/en-us/windows/win32/controls/edit-controls)
//! and the selection messages in
//! [EM_SETSEL](https://learn.microsoft.com/en-us/windows/win32/controls/em-setsel).

use crate::clipboard::Clipboard;

/// Hard cap on stored UTF-16 units, independent of the control's own limit.
pub const MAX_EDIT_UNITS: usize = 1_048_576;

/// A single-line edit control's text state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditBuffer {
    units: Vec<u16>,
    anchor: usize,
    caret: usize,
    limit: usize,
    read_only: bool,
}

impl EditBuffer {
    /// Create an empty buffer. `limit` is the largest number of UTF-16 units
    /// the control accepts, capped at [`MAX_EDIT_UNITS`].
    pub fn new(limit: usize) -> Self {
        Self {
            units: Vec::new(),
            anchor: 0,
            caret: 0,
            limit: limit.min(MAX_EDIT_UNITS),
            read_only: false,
        }
    }

    pub fn text(&self) -> String {
        String::from_utf16(&self.units).unwrap_or_default()
    }

    /// Number of stored UTF-16 units.
    pub fn len(&self) -> usize {
        self.units.len()
    }

    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    pub fn read_only(&self) -> bool {
        self.read_only
    }

    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    /// The fixed end of the selection.
    pub fn anchor(&self) -> usize {
        self.anchor
    }

    /// The stored UTF-16 units without a terminating null.
    pub fn units(&self) -> &[u16] {
        &self.units
    }

    /// Change the future insertion limit. Existing text is not truncated.
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit.min(MAX_EDIT_UNITS);
    }

    /// Replace all text and move both selection ends to its end. Unlike
    /// `set_text`, this models `WM_SETTEXT` on a read-only control, and the
    /// insertion limit does not apply: only [`MAX_EDIT_UNITS`] caps it, as
    /// Microsoft documents for `WM_SETTEXT` after `EM_LIMITTEXT`.
    pub fn replace_all(&mut self, text: &str) -> usize {
        self.units.clear();
        self.anchor = 0;
        self.caret = 0;
        let replacement: Vec<u16> = text.encode_utf16().take(MAX_EDIT_UNITS).collect();
        let mut accepted = replacement.len();
        if accepted > 0 && is_high_surrogate(replacement[accepted - 1]) {
            accepted -= 1;
        }
        self.units.extend_from_slice(&replacement[..accepted]);
        self.anchor = accepted;
        self.caret = accepted;
        self.units.len()
    }

    /// The selection as `(start, end)`, with `start <= end`.
    pub fn selection(&self) -> (usize, usize) {
        if self.anchor <= self.caret {
            (self.anchor, self.caret)
        } else {
            (self.caret, self.anchor)
        }
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.caret
    }

    /// Move both ends of the selection. Values past the end are clamped.
    pub fn set_selection(&mut self, anchor: usize, caret: usize) {
        self.anchor = anchor.min(self.units.len());
        self.caret = caret.min(self.units.len());
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.units.len();
    }

    /// Replace the text. The caret moves to the end and the selection clears.
    pub fn set_text(&mut self, text: &str) {
        self.units.clear();
        self.anchor = 0;
        self.caret = 0;
        self.insert_str(text);
        self.anchor = self.units.len();
        self.caret = self.units.len();
    }

    /// Replace the selection with `text` and move the caret past it.
    ///
    /// Returns the number of UTF-16 units inserted. A read-only buffer or a
    /// full buffer inserts nothing.
    pub fn insert_str(&mut self, text: &str) -> usize {
        if self.read_only {
            return 0;
        }
        let replacement: Vec<u16> = text.encode_utf16().collect();
        self.replace_selection(&replacement)
    }

    /// Replace the selection with one character.
    pub fn insert_char(&mut self, character: char) -> usize {
        if self.read_only {
            return 0;
        }
        let mut units = [0u16; 2];
        self.replace_selection(character.encode_utf16(&mut units))
    }

    fn replace_selection(&mut self, replacement: &[u16]) -> usize {
        let (start, end) = self.selection();
        let room = self.limit.saturating_sub(self.units.len() - (end - start));
        let mut accepted = replacement.len().min(room);
        // Never store the high half of a surrogate pair without its low half.
        if accepted < replacement.len()
            && accepted > 0
            && (0xd800..=0xdbff).contains(&replacement[accepted - 1])
        {
            accepted -= 1;
        }
        self.units
            .splice(start..end, replacement[..accepted].iter().copied());
        self.caret = start + accepted;
        self.anchor = self.caret;
        accepted
    }

    /// Delete the selected text, or the unit before the caret.
    pub fn backspace(&mut self) -> bool {
        if self.read_only {
            return false;
        }
        if self.has_selection() {
            let (start, end) = self.selection();
            self.units.drain(start..end);
            self.anchor = start;
            self.caret = start;
            return true;
        }
        if self.caret == 0 {
            return false;
        }
        let mut start = self.caret - 1;
        if start > 0
            && is_low_surrogate(self.units[start])
            && is_high_surrogate(self.units[start - 1])
        {
            start -= 1;
        }
        self.units.drain(start..self.caret);
        self.anchor = start;
        self.caret = start;
        true
    }

    /// Delete the selected text, or the unit after the caret.
    pub fn delete(&mut self) -> bool {
        if self.read_only {
            return false;
        }
        if self.has_selection() {
            let (start, end) = self.selection();
            self.units.drain(start..end);
            self.anchor = start;
            self.caret = start;
            return true;
        }
        if self.caret >= self.units.len() {
            return false;
        }
        let mut end = self.caret + 1;
        if end < self.units.len()
            && is_high_surrogate(self.units[self.caret])
            && is_low_surrogate(self.units[end])
        {
            end += 1;
        }
        self.units.drain(self.caret..end);
        self.anchor = self.caret;
        true
    }

    /// Move the caret one code point left; `extend` keeps the anchor.
    pub fn move_left(&mut self, extend: bool) -> bool {
        let (start, _) = self.selection();
        let from = if extend { self.caret } else { start };
        if from == 0 {
            if !extend {
                self.anchor = 0;
                self.caret = 0;
            }
            return false;
        }
        let mut to = from - 1;
        if to > 0 && is_low_surrogate(self.units[to]) && is_high_surrogate(self.units[to - 1]) {
            to -= 1;
        }
        self.caret = to;
        if !extend {
            self.anchor = to;
        }
        true
    }

    /// Move the caret one code point right; `extend` keeps the anchor.
    pub fn move_right(&mut self, extend: bool) -> bool {
        let (_, end) = self.selection();
        let from = if extend { self.caret } else { end };
        if from >= self.units.len() {
            if !extend {
                self.anchor = self.units.len();
                self.caret = self.units.len();
            }
            return false;
        }
        let mut to = from + 1;
        if to < self.units.len()
            && is_high_surrogate(self.units[from])
            && is_low_surrogate(self.units[to])
        {
            to += 1;
        }
        self.caret = to;
        if !extend {
            self.anchor = to;
        }
        true
    }

    pub fn move_home(&mut self, extend: bool) -> bool {
        let moved = self.caret != 0;
        self.caret = 0;
        if !extend {
            self.anchor = 0;
        }
        moved
    }

    pub fn move_end(&mut self, extend: bool) -> bool {
        let moved = self.caret != self.units.len();
        self.caret = self.units.len();
        if !extend {
            self.anchor = self.caret;
        }
        moved
    }
}

/// Height of one edit-control text line in pixels.
pub const EDIT_LINE_HEIGHT: i32 = 8;
/// Width of one character cell in the control model.
pub const EDIT_CELL_WIDTH: i32 = 4;
/// Default `WM_SETTEXT` limit of a new edit control.
pub const DEFAULT_EDIT_LIMIT: usize = 32_767;

/// `ES_LEFT`: text starts at the left edge.
pub const ES_LEFT: u32 = 0x0000;
/// `ES_CENTER`: each line is centred.
pub const ES_CENTER: u32 = 0x0001;
/// `ES_RIGHT`: each line ends at the right edge.
pub const ES_RIGHT: u32 = 0x0002;
/// `ES_MULTILINE`: the control stores and shows more than one line.
pub const ES_MULTILINE: u32 = 0x0004;
/// `ES_UPPERCASE`: typed characters become upper case.
pub const ES_UPPERCASE: u32 = 0x0008;
/// `ES_LOWERCASE`: typed characters become lower case.
pub const ES_LOWERCASE: u32 = 0x0010;
/// `ES_PASSWORD`: the renderer shows a mask per stored unit.
pub const ES_PASSWORD: u32 = 0x0020;
/// `ES_AUTOVSCROLL`: the vertical scroll follows the caret.
pub const ES_AUTOVSCROLL: u32 = 0x0040;
/// `ES_AUTOHSCROLL`: the horizontal scroll follows the caret.
pub const ES_AUTOHSCROLL: u32 = 0x0080;
/// `ES_NOHIDESEL`: the selection stays visible when focus leaves.
pub const ES_NOHIDESEL: u32 = 0x0100;
/// `ES_READONLY`: user editing is refused; `WM_SETTEXT` still works.
pub const ES_READONLY: u32 = 0x0800;
/// `ES_WANTRETURN`: a multi-line control keeps Enter as text.
pub const ES_WANTRETURN: u32 = 0x1000;
/// `ES_NUMBER`: only digits may be typed.
pub const ES_NUMBER: u32 = 0x2000;

/// `EN_SETFOCUS`.
pub const EN_SETFOCUS: u32 = 0x0100;
/// `EN_KILLFOCUS`.
pub const EN_KILLFOCUS: u32 = 0x0200;
/// `EN_CHANGE`.
pub const EN_CHANGE: u32 = 0x0300;
/// `EN_UPDATE`.
pub const EN_UPDATE: u32 = 0x0400;
/// `EN_MAXTEXT`.
pub const EN_MAXTEXT: u32 = 0x0501;

/// The three `ES_LEFT/ES_CENTER/ES_RIGHT` values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EditAlignment {
    #[default]
    Left,
    Center,
    Right,
}

/// The properties selected by the `ES_*` style bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct EditStyle {
    pub multiline: bool,
    pub read_only: bool,
    pub password: bool,
    pub auto_hscroll: bool,
    pub auto_vscroll: bool,
    pub uppercase: bool,
    pub lowercase: bool,
    pub number: bool,
    pub no_hide_selection: bool,
    pub want_return: bool,
    pub alignment: EditAlignment,
}

impl EditStyle {
    /// Read the documented style bits. Unknown bits have no effect here.
    pub fn from_style(style: u32) -> Self {
        Self {
            multiline: style & ES_MULTILINE != 0,
            read_only: style & ES_READONLY != 0,
            password: style & ES_PASSWORD != 0,
            auto_hscroll: style & ES_AUTOHSCROLL != 0,
            auto_vscroll: style & ES_AUTOVSCROLL != 0,
            uppercase: style & ES_UPPERCASE != 0,
            lowercase: style & ES_LOWERCASE != 0,
            number: style & ES_NUMBER != 0,
            no_hide_selection: style & ES_NOHIDESEL != 0,
            want_return: style & ES_WANTRETURN != 0,
            alignment: match style & 0x0003 {
                ES_CENTER => EditAlignment::Center,
                ES_RIGHT => EditAlignment::Right,
                _ => EditAlignment::Left,
            },
        }
    }
}

/// One outgoing edit notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditNotification {
    SetFocus,
    KillFocus,
    Update,
    Change,
    MaxText,
}

impl EditNotification {
    /// The `WM_COMMAND` notification code.
    pub fn code(self) -> u32 {
        match self {
            Self::SetFocus => EN_SETFOCUS,
            Self::KillFocus => EN_KILLFOCUS,
            Self::Update => EN_UPDATE,
            Self::Change => EN_CHANGE,
            Self::MaxText => EN_MAXTEXT,
        }
    }
}

/// An edit control: text, `ES_*` properties, caret, selection and scrolling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    buffer: EditBuffer,
    style: EditStyle,
    style_bits: u32,
    top_line: usize,
    left_cell: usize,
    focused: bool,
    password_char: Option<char>,
    modified: bool,
    notifications: Vec<EditNotification>,
}

impl Edit {
    /// Create an empty control with the documented default limit of 32,767
    /// UTF-16 units (capped by [`MAX_EDIT_UNITS`]).
    pub fn new(style_bits: u32) -> Self {
        let style = EditStyle::from_style(style_bits);
        let mut buffer = EditBuffer::new(DEFAULT_EDIT_LIMIT);
        buffer.set_read_only(style.read_only);
        // Microsoft documents the default ES_PASSWORD mask as '*', and that a
        // multiline edit does not support the password style.
        let password_char = (style.password && !style.multiline).then_some('*');
        Self {
            buffer,
            style,
            style_bits,
            top_line: 0,
            left_cell: 0,
            focused: false,
            password_char,
            modified: false,
            notifications: Vec::new(),
        }
    }

    pub fn style(&self) -> EditStyle {
        self.style
    }

    pub fn style_bits(&self) -> u32 {
        self.style_bits
    }

    pub fn text(&self) -> String {
        self.buffer.text()
    }

    pub fn units(&self) -> &[u16] {
        self.buffer.units()
    }

    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    pub fn caret(&self) -> usize {
        self.buffer.caret()
    }

    pub fn anchor(&self) -> usize {
        self.buffer.anchor()
    }

    pub fn selection(&self) -> (usize, usize) {
        self.buffer.selection()
    }

    pub fn has_selection(&self) -> bool {
        self.buffer.has_selection()
    }

    pub fn limit(&self) -> usize {
        self.buffer.limit()
    }

    /// `EM_LIMITTEXT`; zero sets the documented maximum, 0x7FFFFFFE for a
    /// single-line control or -1 for a multiline control, capped by
    /// [`MAX_EDIT_UNITS`].
    pub fn set_limit(&mut self, limit: usize) {
        self.buffer
            .set_limit(if limit == 0 { MAX_EDIT_UNITS } else { limit });
    }

    pub fn read_only(&self) -> bool {
        self.buffer.read_only()
    }

    /// Change the read-only property and keep the `ES_READONLY` style bit in
    /// step with it.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.buffer.set_read_only(read_only);
        if read_only {
            self.style_bits |= ES_READONLY;
        } else {
            self.style_bits &= !ES_READONLY;
        }
        self.style.read_only = read_only;
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    /// Set focus and record the matching `EN_SETFOCUS` or `EN_KILLFOCUS`.
    pub fn set_focus(&mut self, focused: bool) {
        if self.focused == focused {
            return;
        }
        self.focused = focused;
        self.notifications.push(if focused {
            EditNotification::SetFocus
        } else {
            EditNotification::KillFocus
        });
    }

    /// The explicit `EM_SETPASSWORDCHAR` mask, if one was set.
    pub fn password_char(&self) -> Option<char> {
        self.password_char
    }

    /// Set or remove the mask. Microsoft documents that a zero character
    /// removes the current `ES_PASSWORD` style, and that setting a character
    /// enables password masking.
    pub fn set_password_char(&mut self, password_char: Option<char>) {
        self.password_char = password_char;
        if password_char.is_some() {
            self.style.password = true;
            self.style_bits |= ES_PASSWORD;
        } else {
            self.style.password = false;
            self.style_bits &= !ES_PASSWORD;
        }
    }

    /// The `EM_GETMODIFY` flag. There is no undo stack, so this is set by
    /// text changes and by `EM_SETMODIFY` only.
    pub fn modified(&self) -> bool {
        self.modified
    }

    pub fn set_modified(&mut self, modified: bool) {
        self.modified = modified;
    }

    /// Replace all text, including on a read-only control, as `WM_SETTEXT`
    /// does. The caret moves to the end and the scroll position resets.
    pub fn set_text(&mut self, text: &str) {
        let before = self.text();
        // The control stores one newline per line; a Windows line break is
        // either one; keep the model's single form.
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        self.buffer.replace_all(&normalized);
        self.top_line = 0;
        self.left_cell = 0;
        if before != self.text() {
            self.record_change();
        }
    }

    /// Replace the selection with typed or pasted text. Newlines, the number
    /// filter and the case styles apply. Returns the accepted UTF-16 units.
    pub fn replace_str(&mut self, text: &str) -> usize {
        if self.read_only() {
            return 0;
        }
        let filtered = self.filter_text(text);
        if filtered.is_empty() {
            return 0;
        }
        let total = filtered.encode_utf16().count();
        let (start, end) = self.selection();
        let room = self
            .limit()
            .saturating_sub(self.len().saturating_sub(end - start));
        if room == 0 {
            self.notifications.push(EditNotification::MaxText);
            return 0;
        }
        let accepted = self.buffer.insert_str(&filtered);
        if accepted > 0 {
            self.record_change();
        }
        if accepted < total {
            self.notifications.push(EditNotification::MaxText);
        }
        accepted
    }

    /// Type one character through the style filters.
    pub fn insert_char(&mut self, character: char) -> usize {
        let mut encoded = [0u8; 4];
        self.replace_str(character.encode_utf8(&mut encoded))
    }

    fn filter_text(&self, text: &str) -> String {
        let mut filtered = String::with_capacity(text.len());
        let mut characters = text.chars().peekable();
        while let Some(character) = characters.next() {
            let character = match character {
                '\r' => {
                    if characters.peek() == Some(&'\n') {
                        characters.next();
                    }
                    '\n'
                }
                other => other,
            };
            if !self.style.multiline && character == '\n' {
                continue;
            }
            if self.style.number && !character.is_ascii_digit() {
                continue;
            }
            let character = if self.style.uppercase {
                character.to_ascii_uppercase()
            } else if self.style.lowercase {
                character.to_ascii_lowercase()
            } else {
                character
            };
            filtered.push(character);
        }
        filtered
    }

    pub fn backspace(&mut self) -> bool {
        let changed = self.buffer.backspace();
        if changed {
            self.record_change();
        }
        changed
    }

    pub fn delete(&mut self) -> bool {
        let changed = self.buffer.delete();
        if changed {
            self.record_change();
        }
        changed
    }

    fn record_change(&mut self) {
        self.modified = true;
        self.notifications.push(EditNotification::Update);
        self.notifications.push(EditNotification::Change);
    }

    pub fn take_notifications(&mut self) -> Vec<EditNotification> {
        std::mem::take(&mut self.notifications)
    }

    pub fn clear_notifications(&mut self) {
        self.notifications.clear();
    }

    /// The ordered selection range.
    pub fn set_selection(&mut self, anchor: i32, caret: i32) {
        let length = self.len() as i64;
        let resolve = |value: i32| {
            if value == -1 {
                length as usize
            } else if value < 0 {
                0
            } else {
                (value as i64).min(length) as usize
            }
        };
        self.buffer.set_selection(resolve(anchor), resolve(caret));
    }

    pub fn select_all(&mut self) {
        self.buffer.select_all();
    }

    pub fn move_left(&mut self, extend: bool) -> bool {
        self.buffer.move_left(extend)
    }

    pub fn move_right(&mut self, extend: bool) -> bool {
        self.buffer.move_right(extend)
    }

    pub fn move_home(&mut self, extend: bool) -> bool {
        let target = if self.style.multiline {
            self.line_start(self.line_of_caret())
        } else {
            0
        };
        self.move_caret_to(target, extend)
    }

    pub fn move_end(&mut self, extend: bool) -> bool {
        let target = if self.style.multiline {
            self.line_end(self.line_of_caret())
        } else {
            self.len()
        };
        self.move_caret_to(target, extend)
    }

    pub fn move_up(&mut self, extend: bool) -> bool {
        self.move_vertical(-1, extend)
    }

    pub fn move_down(&mut self, extend: bool) -> bool {
        self.move_vertical(1, extend)
    }

    fn move_vertical(&mut self, delta: i32, extend: bool) -> bool {
        if !self.style.multiline {
            return false;
        }
        let line = self.line_of_caret();
        let target_line = if delta < 0 {
            if line == 0 {
                return false;
            }
            line - 1
        } else {
            if line + 1 >= self.line_count() {
                return false;
            }
            line + 1
        };
        let column = self.caret().saturating_sub(self.line_start(line));
        let target = self
            .line_start(target_line)
            .saturating_add(column.min(self.line_length(target_line)));
        self.move_caret_to(target, extend)
    }

    fn move_caret_to(&mut self, target: usize, extend: bool) -> bool {
        let changed = self.caret() != target || (!extend && self.has_selection());
        if extend {
            self.buffer.set_selection(self.buffer.anchor(), target);
        } else {
            self.buffer.set_selection(target, target);
        }
        changed
    }

    /// Number of logical lines. An empty control has one empty line.
    pub fn line_count(&self) -> usize {
        self.units()
            .iter()
            .filter(|&&unit| unit == u16::from(b'\n'))
            .count()
            + 1
    }

    fn line_starts(&self) -> Vec<usize> {
        let mut starts = vec![0usize];
        for (index, &unit) in self.units().iter().enumerate() {
            if unit == u16::from(b'\n') {
                starts.push(index + 1);
            }
        }
        starts
    }

    pub fn line_start(&self, line: usize) -> usize {
        let starts = self.line_starts();
        starts[line.min(starts.len().saturating_sub(1))]
    }

    /// The end of one line, excluding its newline.
    pub fn line_end(&self, line: usize) -> usize {
        let starts = self.line_starts();
        let line = line.min(starts.len().saturating_sub(1));
        match starts.get(line + 1) {
            Some(next) => next.saturating_sub(1),
            None => self.len(),
        }
    }

    pub fn line_length(&self, line: usize) -> usize {
        self.line_end(line).saturating_sub(self.line_start(line))
    }

    pub fn line_of(&self, index: usize) -> usize {
        let index = index.min(self.len());
        self.line_starts()
            .iter()
            .rposition(|&start| start <= index)
            .unwrap_or(0)
    }

    pub fn line_of_caret(&self) -> usize {
        self.line_of(self.caret())
    }

    pub fn top_line(&self) -> usize {
        self.top_line
    }

    pub fn set_top_line(&mut self, line: usize) {
        self.top_line = line.min(self.line_count().saturating_sub(1));
    }

    pub fn left_cell(&self) -> usize {
        self.left_cell
    }

    pub fn set_left_cell(&mut self, cell: usize) {
        self.left_cell = cell;
    }

    /// Scroll by character cells and lines, as `EM_LINESCROLL` does.
    pub fn scroll_lines(&mut self, horizontal: i32, vertical: i32) {
        self.top_line = (self.top_line as i64 + i64::from(vertical))
            .clamp(0, self.line_count().saturating_sub(1) as i64) as usize;
        self.left_cell = (self.left_cell as i64 + i64::from(horizontal)).max(0) as usize;
    }

    /// Scroll the smallest amount that shows the caret in the given inner
    /// rectangle. The renderer draws eight-pixel lines and four-pixel cells.
    pub fn ensure_caret_visible(&mut self, inner_height: i32, inner_width: i32) {
        let visible_lines = (inner_height.max(0) as usize).div_ceil(EDIT_LINE_HEIGHT as usize);
        let visible_lines = visible_lines.max(1);
        let line = self.line_of_caret();
        if line < self.top_line {
            self.top_line = line;
        } else if line >= self.top_line + visible_lines {
            self.top_line = line + 1 - visible_lines;
        }
        let columns = (inner_width.max(0) as usize) / EDIT_CELL_WIDTH as usize;
        if columns == 0 {
            return;
        }
        let column = self.caret().saturating_sub(self.line_start(line));
        if column < self.left_cell {
            self.left_cell = column;
        } else if column >= self.left_cell + columns {
            self.left_cell = column + 1 - columns;
        }
    }

    /// Copy the selection with `CF_UNICODETEXT`. The clipboard is opened and
    /// closed only when this call opened it.
    pub fn copy_to_clipboard(&self, clipboard: &mut Clipboard, owner: u32) -> bool {
        // Microsoft documents that a password edit never copies its text.
        if self.style.password {
            return false;
        }
        let (start, end) = self.selection();
        if start == end {
            return false;
        }
        let opened = clipboard.owner().is_none();
        if opened {
            if clipboard.open(owner).is_err() {
                return false;
            }
        } else if clipboard.owner() != Some(owner) {
            return false;
        }
        let selected = String::from_utf16(&self.units()[start..end]).unwrap_or_default();
        let result = clipboard
            .empty(owner)
            .and_then(|()| clipboard.set_wide_text(owner, &selected));
        if opened {
            let _ = clipboard.close(owner);
        }
        result.is_ok()
    }

    pub fn cut_to_clipboard(&mut self, clipboard: &mut Clipboard, owner: u32) -> bool {
        if self.style.password {
            return false;
        }
        if !self.copy_to_clipboard(clipboard, owner) {
            return false;
        }
        self.delete()
    }

    pub fn paste_from_clipboard(&mut self, clipboard: &Clipboard) -> usize {
        let Some(text) = clipboard.wide_text() else {
            return 0;
        };
        self.replace_str(&text)
    }
}

fn is_high_surrogate(unit: u16) -> bool {
    (0xd800..=0xdbff).contains(&unit)
}

fn is_low_surrogate(unit: u16) -> bool {
    (0xdc00..=0xdfff).contains(&unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_and_navigation_follow_the_caret() {
        let mut edit = EditBuffer::new(64);
        edit.insert_str("abc");
        assert_eq!(edit.text(), "abc");
        assert_eq!(edit.caret(), 3);
        assert!(edit.move_left(false));
        assert_eq!(edit.caret(), 2);
        edit.insert_char('X');
        assert_eq!(edit.text(), "abXc");
        assert!(edit.backspace());
        assert_eq!(edit.text(), "abc");
        assert!(edit.move_home(false));
        assert!(!edit.move_left(false));
        assert!(edit.move_end(true));
        assert_eq!(edit.selection(), (0, 3));
    }

    #[test]
    fn a_selection_is_replaced_once() {
        let mut edit = EditBuffer::new(64);
        edit.insert_str("hello");
        edit.set_selection(1, 4);
        assert_eq!(edit.selection(), (1, 4));
        assert_eq!(edit.insert_str("i"), 1);
        assert_eq!(edit.text(), "hio");
        assert!(!edit.has_selection());
        assert!(edit.delete());
        assert_eq!(edit.text(), "hi");
        assert!(!edit.delete());
    }

    #[test]
    fn surrogate_pairs_are_never_split() {
        let mut edit = EditBuffer::new(64);
        edit.insert_str("a\u{1F600}b");
        assert_eq!(edit.len(), 4);
        edit.move_home(false);
        assert!(edit.move_right(false));
        assert_eq!(edit.caret(), 1);
        // Moving right crosses the pair as one code point.
        assert!(edit.move_right(false));
        assert_eq!(edit.caret(), 3);
        assert!(edit.move_left(false));
        assert_eq!(edit.caret(), 1);
        assert!(edit.move_left(false));
        assert_eq!(edit.caret(), 0);
        assert!(edit.move_right(false));
        assert_eq!(edit.caret(), 1);
        assert!(edit.delete());
        // Deleting from the emoji's start removes both halves, not one.
        assert_eq!(edit.text(), "ab");
    }

    #[test]
    fn the_limit_and_read_only_state_are_honoured() {
        let mut edit = EditBuffer::new(3);
        assert_eq!(edit.insert_str("abcdef"), 3);
        assert_eq!(edit.text(), "abc");
        edit.set_read_only(true);
        assert_eq!(edit.insert_str("z"), 0);
        assert!(!edit.backspace());
        edit.set_read_only(false);
        edit.set_text("😀😀");
        // Each emoji is two units, so only one fits in three units.
        assert_eq!(edit.text(), "😀");
    }

    #[test]
    fn edit_selections_clamp_and_answer_in_order() {
        let mut edit = Edit::new(0);
        edit.set_text("abc");
        // EM_SETSEL values of -1 mean the end of the text.
        edit.set_selection(-1, -1);
        assert_eq!(edit.selection(), (3, 3));
        // An inverted pair keeps its anchor, and the ordered form is stable.
        edit.set_selection(2, 1);
        assert_eq!(edit.selection(), (1, 2));
        assert_eq!(edit.caret(), 1);
        // Values before the start and past the end clamp.
        edit.set_selection(-5, 0);
        assert_eq!(edit.selection(), (0, 0));
        edit.set_selection(99, 0);
        assert_eq!(edit.selection(), (0, 3));
        edit.set_selection(1, -1);
        assert_eq!(edit.selection(), (1, 3));
        assert_eq!(edit.anchor(), 1);
    }

    #[test]
    fn edit_reports_notifications_for_focus_and_changes() {
        let mut edit = Edit::new(ES_MULTILINE);
        assert!(edit.take_notifications().is_empty());
        edit.set_focus(true);
        assert_eq!(edit.take_notifications(), vec![EditNotification::SetFocus]);
        // A repeated focus change records nothing.
        edit.set_focus(true);
        assert!(edit.take_notifications().is_empty());
        edit.insert_char('a');
        assert_eq!(
            edit.take_notifications(),
            vec![EditNotification::Update, EditNotification::Change]
        );
        edit.set_focus(false);
        assert_eq!(edit.take_notifications(), vec![EditNotification::KillFocus]);
        edit.set_modified(false);
        assert!(!edit.modified());
        assert_eq!(edit.caret(), 1);
    }

    #[test]
    fn edit_lines_scroll_and_the_limit_bounds_typing() {
        let mut edit = Edit::new(ES_MULTILINE | ES_AUTOVSCROLL);
        edit.set_text("ONE\nTWO\nTHREE");
        assert_eq!(edit.line_count(), 3);
        assert_eq!(edit.line_start(1), 4);
        assert_eq!(edit.line_end(1), 7);
        assert_eq!(edit.line_length(1), 3);
        assert_eq!(edit.line_of(5), 1);
        assert_eq!(edit.line_of(99), 2);
        edit.set_top_line(2);
        edit.scroll_lines(3, -1);
        assert_eq!(edit.top_line(), 1);
        assert_eq!(edit.left_cell(), 3);
        edit.set_selection(0, 0);
        edit.set_focus(true);
        edit.ensure_caret_visible(16, 40);
        // The caret sits on line zero, so the view scrolls back to it.
        assert_eq!(edit.top_line(), 0);
        // A two-unit limit accepts two units of a four-unit replacement and
        // reports that the text was cut short.
        edit.set_limit(2);
        edit.select_all();
        assert_eq!(edit.replace_str("ABCD"), 2);
        assert_eq!(edit.text(), "AB");
        assert!(
            edit.take_notifications()
                .contains(&EditNotification::MaxText)
        );
        // Zero sets the documented maximum, capped by the hard unit cap.
        edit.set_limit(0);
        assert_eq!(edit.limit(), MAX_EDIT_UNITS);
        // WM_SETTEXT ignores the insertion limit.
        edit.set_limit(2);
        edit.set_text("ABCDE");
        assert_eq!(edit.text(), "ABCDE");
    }

    #[test]
    fn focus_transitions_keep_the_selection_and_report_in_order() {
        let mut edit = Edit::new(ES_NOHIDESEL);
        assert!(edit.style().no_hide_selection);
        edit.set_text("abc");
        // WM_SETTEXT reports its own change before any focus notice.
        assert_eq!(
            edit.take_notifications(),
            vec![EditNotification::Update, EditNotification::Change]
        );
        edit.set_selection(1, 2);
        edit.set_focus(true);
        // Focus does not move either end of the selection.
        assert_eq!(edit.selection(), (1, 2));
        assert_eq!(edit.anchor(), 1);
        assert_eq!(edit.caret(), 2);
        assert_eq!(edit.take_notifications(), vec![EditNotification::SetFocus]);
        edit.set_focus(false);
        assert_eq!(edit.selection(), (1, 2));
        assert_eq!(edit.take_notifications(), vec![EditNotification::KillFocus]);
    }

    #[test]
    fn edit_password_mask_and_read_only_follow_the_messages() {
        let mut edit = Edit::new(ES_PASSWORD | ES_READONLY);
        assert!(edit.read_only());
        // User input is refused while WM_SETTEXT still replaces the text.
        assert_eq!(edit.insert_char('x'), 0);
        edit.set_text("ab");
        assert_eq!(edit.text(), "ab");
        // The documented ES_PASSWORD default mask is the asterisk.
        assert_eq!(edit.password_char(), Some('*'));
        edit.set_password_char(Some('#'));
        assert_eq!(edit.password_char(), Some('#'));
        // A zero mask removes the style, and a new mask enables it again.
        edit.set_password_char(None);
        assert_eq!(edit.password_char(), None);
        assert_eq!(edit.style_bits() & ES_PASSWORD, 0);
        edit.set_password_char(Some('*'));
        assert_ne!(edit.style_bits() & ES_PASSWORD, 0);
        edit.set_read_only(false);
        assert!(!edit.read_only());
        assert_eq!(edit.style_bits() & ES_READONLY, 0);
        assert_eq!(edit.insert_char('c'), 1);
        assert_eq!(edit.text(), "abc");
        // A password control never copies or cuts its text.
        edit.set_password_char(Some('*'));
        edit.select_all();
        let mut clipboard = Clipboard::new();
        assert!(!edit.copy_to_clipboard(&mut clipboard, 7));
        assert!(!edit.cut_to_clipboard(&mut clipboard, 7));
        assert_eq!(edit.text(), "abc");
    }
}
