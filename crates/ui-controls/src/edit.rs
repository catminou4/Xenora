// SPDX-License-Identifier: GPL-3.0-or-later

//! A bounded single-line edit buffer with a caret and a selection.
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
}
