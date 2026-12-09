// SPDX-License-Identifier: GPL-3.0-or-later

//! List-box state: strings, single or multiple selection and the top index.
//!
//! The message rules follow Microsoft's public list box reference:
//! [`LB_SETSEL`](https://learn.microsoft.com/en-us/windows/win32/controls/lb-setsel),
//! [`LB_SETCURSEL`](https://learn.microsoft.com/en-us/windows/win32/controls/lb-setcursel),
//! [`LB_GETCURSEL`](https://learn.microsoft.com/en-us/windows/win32/controls/lb-getcursel),
//! [`LB_SETTOPINDEX`](https://learn.microsoft.com/en-us/windows/win32/controls/lb-settopindex),
//! [`LB_SETCARETINDEX`](https://learn.microsoft.com/en-us/windows/win32/controls/lb-setcaretindex),
//! [`LB_GETCARETINDEX`](https://learn.microsoft.com/en-us/windows/win32/controls/lb-getcaretindex),
//! [`LB_GETSELCOUNT`](https://learn.microsoft.com/en-us/windows/win32/controls/lb-getselcount),
//! [`LB_GETSELITEMS`](https://learn.microsoft.com/en-us/windows/win32/controls/lb-getselitems),
//! [`LB_FINDSTRING`](https://learn.microsoft.com/en-us/windows/win32/controls/lb-findstring)
//! and the [list box styles](https://learn.microsoft.com/en-us/windows/win32/controls/list-box-styles).
//!
//! Xenora models strings with fixed eight-pixel rows. Sorting, owner drawing,
//! variable item heights, tab stops, columns and horizontal scrolling are not
//! modelled. `LBS_EXTENDEDSEL` behaves like `LBS_MULTIPLESEL`: selection is a
//! set, without a shift anchor or keyboard range extension. Search and
//! comparison are case-insensitive ASCII, not a locale collation.

use crate::scroll::ScrollBar;

/// Height of one list-box row in pixels.
pub const ITEM_HEIGHT: i32 = 8;
/// Largest number of items one list box may hold. Further inserts answer
/// [`ERRSPACE`].
pub const MAX_ITEMS: usize = 10_000;
/// `LB_ERR`: the message failed or has no answer.
pub const ERR: i32 = -1;
/// `LB_ERRSPACE`: the list box cannot hold another item.
pub const ERRSPACE: i32 = -2;

/// `LBS_MULTIPLESEL`: any number of items can be selected.
pub const LBS_MULTIPLESEL: u32 = 0x0008;
/// `LBS_NOINTEGRALHEIGHT`: a partly visible last row counts as visible.
pub const LBS_NOINTEGRALHEIGHT: u32 = 0x0100;
/// `LBS_EXTENDEDSEL`: Xenora models it as multiple selection.
pub const LBS_EXTENDEDSEL: u32 = 0x0800;
/// `LBS_DISABLENOSCROLL`: show a disabled scrollbar when the items fit.
pub const LBS_DISABLENOSCROLL: u32 = 0x1000;
/// `WS_VSCROLL`: the list box may paint a vertical scrollbar.
pub const WS_VSCROLL: u32 = 0x0020_0000;
/// Width of the vertical scrollbar a list box paints, in pixels.
pub const SCROLLBAR_WIDTH: i32 = 16;

/// Which selection rule a list box follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionMode {
    /// One selected item at most; `LB_SETCURSEL` owns it.
    Single,
    /// Any number of selected items; `LB_SETSEL` owns each one.
    Multiple,
}

impl SelectionMode {
    /// The mode the documented style bits select.
    pub fn from_style(style: u32) -> Self {
        if style & (LBS_MULTIPLESEL | LBS_EXTENDEDSEL) != 0 {
            Self::Multiple
        } else {
            Self::Single
        }
    }
}

/// The item strings, selection set and scroll position of one list box.
#[derive(Clone, Debug)]
pub struct ListBox {
    items: Vec<Vec<u8>>,
    selected: Vec<bool>,
    caret: i32,
    top: i32,
    mode: SelectionMode,
}

impl ListBox {
    pub fn new(mode: SelectionMode) -> Self {
        Self {
            items: Vec::new(),
            selected: Vec::new(),
            caret: -1,
            top: 0,
            mode,
        }
    }

    pub fn mode(&self) -> SelectionMode {
        self.mode
    }

    /// Change the selection rule. Moving to single selection keeps at most
    /// the first selected item, or the caret when it is selected.
    pub fn set_mode(&mut self, mode: SelectionMode) {
        if mode == self.mode {
            return;
        }
        self.mode = mode;
        if mode == SelectionMode::Single {
            let keep = self
                .selected
                .iter()
                .position(|&selected| selected)
                .map(|index| index as i32)
                .or(Some(self.caret))
                .filter(|&index| index >= 0 && (index as usize) < self.items.len());
            self.selected.fill(false);
            if let Some(index) = keep {
                self.selected[index as usize] = true;
                self.caret = index;
            }
        }
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn item(&self, index: usize) -> Option<&[u8]> {
        self.items.get(index).map(Vec::as_slice)
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.selected.get(index).copied().unwrap_or(false)
    }

    /// Append one item, as `LB_ADDSTRING` does. The item is never sorted.
    pub fn add(&mut self, text: Vec<u8>) -> i32 {
        if self.items.len() >= MAX_ITEMS {
            return ERRSPACE;
        }
        self.items.push(text);
        self.selected.push(false);
        if self.caret < 0 {
            self.caret = 0;
        }
        (self.items.len() - 1) as i32
    }

    /// Insert before `index`, as `LB_INSERTSTRING` does. `-1` and an index
    /// past the end append; other negative indices are refused.
    pub fn insert(&mut self, index: i32, text: Vec<u8>) -> i32 {
        if self.items.len() >= MAX_ITEMS {
            return ERRSPACE;
        }
        let position = if index == -1 {
            self.items.len()
        } else if index < -1 {
            return ERR;
        } else {
            (index as usize).min(self.items.len())
        };
        self.items.insert(position, text);
        self.selected.insert(position, false);
        if self.caret < 0 {
            self.caret = position as i32;
        } else if self.caret as usize >= position {
            self.caret += 1;
        }
        if self.top as usize >= position && self.top > 0 {
            self.top += 1;
        }
        position as i32
    }

    /// Remove one item, as `LB_DELETESTRING` does. The answer is the number
    /// of items that remain, or [`ERR`].
    pub fn delete(&mut self, index: i32) -> i32 {
        if index < 0 || index as usize >= self.items.len() {
            return ERR;
        }
        let index = index as usize;
        self.items.remove(index);
        self.selected.remove(index);
        if self.caret == index as i32 {
            self.caret = -1;
        } else if self.caret > index as i32 {
            self.caret -= 1;
        }
        if index < self.top as usize && self.top > 0 {
            self.top -= 1;
        }
        if self.top as usize >= self.items.len() {
            self.top = self.items.len().saturating_sub(1) as i32;
        }
        self.items.len() as i32
    }

    /// `LB_RESETCONTENT`: remove every item and the selection.
    pub fn reset(&mut self) {
        self.items.clear();
        self.selected.clear();
        self.caret = -1;
        self.top = 0;
    }

    /// `LB_FINDSTRING` (`exact == false`) and `LB_FINDSTRINGEXACT`.
    ///
    /// `start` is the item before the first one searched; `-1` starts at the
    /// beginning. The search wraps and compares ASCII case-insensitively.
    pub fn find(&self, start: i32, needle: &[u8], exact: bool) -> i32 {
        if self.items.is_empty() {
            return ERR;
        }
        let begin = if start < 0 {
            0
        } else {
            ((start as usize) + 1) % self.items.len()
        };
        for offset in 0..self.items.len() {
            let index = (begin + offset) % self.items.len();
            let item = &self.items[index];
            let matches = if exact {
                item.eq_ignore_ascii_case(needle)
            } else {
                item.len() >= needle.len() && item[..needle.len()].eq_ignore_ascii_case(needle)
            };
            if matches {
                return index as i32;
            }
        }
        ERR
    }

    /// The item the single-selection cursor names, or the focus item in a
    /// multiple-selection list. `-1` means none.
    pub fn cursor(&self) -> i32 {
        if self.mode == SelectionMode::Single {
            self.selected
                .iter()
                .position(|&selected| selected)
                .map_or(-1, |index| index as i32)
        } else {
            self.caret
        }
    }

    /// `LB_SETCURSEL`. Single selection only.
    ///
    /// An index of `-1` clears the selection and answers [`ERR`], as the
    /// documented message does even though it succeeds. A selected item is
    /// scrolled into view by the caller, which knows the visible row count.
    pub fn set_cursor(&mut self, index: i32) -> i32 {
        if self.mode != SelectionMode::Single {
            return ERR;
        }
        if index == -1 {
            self.selected.fill(false);
            self.caret = -1;
            return ERR;
        }
        if index < 0 || index as usize >= self.items.len() {
            return ERR;
        }
        self.selected.fill(false);
        self.selected[index as usize] = true;
        self.caret = index;
        0
    }

    /// `LB_SETSEL`. Multiple selection only. `index == -1` changes every
    /// item; other out-of-range indices are refused.
    pub fn set_selected(&mut self, index: i32, selected: bool) -> i32 {
        if self.mode != SelectionMode::Multiple {
            return ERR;
        }
        if index == -1 {
            self.selected.fill(selected);
            return 0;
        }
        if index < 0 || index as usize >= self.items.len() {
            return ERR;
        }
        self.selected[index as usize] = selected;
        0
    }

    pub fn selected_count(&self) -> usize {
        self.selected.iter().filter(|&&selected| selected).count()
    }

    pub fn selected_indices(&self, limit: usize) -> Vec<usize> {
        self.selected
            .iter()
            .enumerate()
            .filter(|(_, selected)| **selected)
            .map(|(index, _)| index)
            .take(limit)
            .collect()
    }

    /// The focus item, or `-1` when none is set.
    pub fn caret(&self) -> i32 {
        self.caret
    }

    /// `LB_SETCARETINDEX`: move the focus rectangle. The caller applies the
    /// single-selection rule and scrolls the item into view.
    pub fn set_caret(&mut self, index: i32) -> i32 {
        if index < 0 || index as usize >= self.items.len() {
            return ERR;
        }
        self.caret = index;
        0
    }

    /// The stored top index. The paint path clamps it for the visible count.
    pub fn top(&self) -> i32 {
        self.top
    }

    /// The largest top index that still fills the visible rows.
    pub fn maximum_top(&self, visible: usize) -> i32 {
        (self.items.len() as i64 - visible.max(1) as i64).max(0) as i32
    }

    /// The top index clamped so the last page is never blank.
    pub fn top_for(&self, visible: usize) -> i32 {
        self.top.clamp(0, self.maximum_top(visible))
    }

    /// `LB_SETTOPINDEX`: scroll so the item is at the top, or as close as the
    /// last page allows. An index past the end is refused.
    pub fn set_top(&mut self, index: i32, visible: usize) -> i32 {
        if index < 0 || index as usize >= self.items.len() {
            return ERR;
        }
        self.top = index.min(self.maximum_top(visible));
        0
    }

    /// Scroll just far enough that `index` lies inside the visible rows.
    pub fn scroll_into_view(&mut self, index: i32, visible: usize) {
        if index < 0 || index as usize >= self.items.len() {
            return;
        }
        let visible = visible.max(1) as i32;
        if index < self.top {
            self.top = index;
        } else if index >= self.top.saturating_add(visible) {
            self.top = index.saturating_add(1).saturating_sub(visible);
        }
        self.top = self.top_for(visible as usize);
    }

    /// Rows that fit in `inner_height` pixels.
    ///
    /// Without `LBS_NOINTEGRALHEIGHT`, Windows sizes the control so no row is
    /// cut; Xenora keeps the given rectangle and counts only whole rows.
    /// With the style, a partly visible last row counts, so the scrollbar page
    /// matches the pixels that can show part of that row.
    pub fn visible_count(inner_height: i32, no_integral_height: bool) -> usize {
        if inner_height <= 0 {
            return 0;
        }
        let rows = if no_integral_height {
            (inner_height + ITEM_HEIGHT - 1) / ITEM_HEIGHT
        } else {
            inner_height / ITEM_HEIGHT
        };
        rows.max(0) as usize
    }

    /// The item indices that start at the top index and fit the height.
    pub fn visible_range(
        &self,
        inner_height: i32,
        no_integral_height: bool,
    ) -> std::ops::Range<usize> {
        let visible = Self::visible_count(inner_height, no_integral_height);
        if visible == 0 {
            return 0..0;
        }
        let top = self.top_for(visible) as usize;
        let end = top.saturating_add(visible).min(self.items.len());
        top..end
    }

    /// A scrollbar whose page is the visible row count and whose position is
    /// the clamped top index. An empty list answers a disabled bar.
    pub fn scrollbar(&self, inner_height: i32, no_integral_height: bool) -> ScrollBar {
        let visible = Self::visible_count(inner_height, no_integral_height).max(1);
        let mut bar = ScrollBar::new();
        if !self.items.is_empty() {
            let _ = bar.set_range(0, (self.items.len() - 1) as i32, visible as u32);
            bar.set_position(self.top_for(visible));
        }
        bar
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(list: &mut ListBox, values: &[&[u8]]) {
        for value in values {
            list.add(value.to_vec());
        }
    }

    #[test]
    fn insert_delete_and_reset_report_the_documented_counts() {
        let mut list = ListBox::new(SelectionMode::Single);
        assert_eq!(list.add(b"ONE".to_vec()), 0);
        assert_eq!(list.add(b"THREE".to_vec()), 1);
        assert_eq!(list.insert(1, b"TWO".to_vec()), 1);
        assert_eq!(list.insert(-1, b"FOUR".to_vec()), 3);
        assert_eq!(list.insert(99, b"FIVE".to_vec()), 4);
        assert_eq!(list.insert(-2, b"NOPE".to_vec()), ERR);
        assert_eq!(list.len(), 5);
        assert_eq!(list.item(1), Some(&b"TWO"[..]));
        assert_eq!(list.delete(1), 4);
        assert_eq!(list.delete(99), ERR);
        assert_eq!(list.delete(-1), ERR);
        list.reset();
        assert!(list.is_empty());
        assert_eq!(list.cursor(), -1);
        assert_eq!(list.top(), 0);
    }

    #[test]
    fn find_is_case_insensitive_and_wraps() {
        let mut list = ListBox::new(SelectionMode::Single);
        items(&mut list, &[b"Alpha", b"Beta", b"alphabet", b"Gamma"]);
        assert_eq!(list.find(-1, b"alph", false), 0);
        assert_eq!(list.find(0, b"ALPH", false), 2);
        assert_eq!(list.find(2, b"alpha", false), 0);
        assert_eq!(list.find(-1, b"BETA", true), 1);
        assert_eq!(list.find(-1, b"beta", false), 1);
        assert_eq!(list.find(-1, b"beta", true), 1);
        assert_eq!(list.find(-1, b"bet", true), ERR);
        assert_eq!(list.find(-1, b"Delta", false), ERR);
    }

    #[test]
    fn single_selection_clears_and_clearing_answers_err() {
        let mut list = ListBox::new(SelectionMode::Single);
        items(&mut list, &[b"ONE", b"TWO"]);
        assert_eq!(list.cursor(), -1);
        assert_eq!(list.set_cursor(1), 0);
        assert_eq!(list.cursor(), 1);
        assert!(list.is_selected(1));
        assert_eq!(list.set_cursor(0), 0);
        assert!(!list.is_selected(1));
        assert_eq!(list.set_cursor(99), ERR);
        // The documented message answers LB_ERR when it clears the selection.
        assert_eq!(list.set_cursor(-1), ERR);
        assert_eq!(list.cursor(), -1);
        assert_eq!(list.selected_count(), 0);
        assert_eq!(list.set_selected(0, true), ERR);
    }

    #[test]
    fn multiple_selection_sets_all_items_and_lists_them() {
        let mut list = ListBox::new(SelectionMode::Multiple);
        items(&mut list, &[b"ONE", b"TWO", b"THREE", b"FOUR"]);
        assert_eq!(list.set_selected(1, true), 0);
        assert_eq!(list.set_selected(3, true), 0);
        assert_eq!(list.set_selected(1, false), 0);
        assert_eq!(list.selected_count(), 1);
        assert_eq!(list.selected_indices(10), vec![3]);
        assert_eq!(list.set_selected(-1, true), 0);
        assert_eq!(list.selected_count(), 4);
        assert_eq!(list.selected_indices(2), vec![0, 1]);
        assert_eq!(list.set_selected(4, true), ERR);
        assert_eq!(list.set_cursor(0), ERR);
    }

    #[test]
    fn top_index_caret_and_visible_rows_follow_the_height() {
        let mut list = ListBox::new(SelectionMode::Multiple);
        for index in 0..10 {
            list.add(format!("ITEM{index}").into_bytes());
        }
        assert_eq!(ListBox::visible_count(50, false), 6);
        assert_eq!(ListBox::visible_count(50, true), 7);
        assert_eq!(ListBox::visible_count(0, false), 0);
        assert_eq!(list.top_for(6), 0);
        assert_eq!(list.set_top(8, 6), 0);
        assert_eq!(list.top(), 4, "the last page keeps six rows");
        assert_eq!(list.set_top(10, 6), ERR);
        list.scroll_into_view(0, 6);
        assert_eq!(list.top(), 0);
        list.scroll_into_view(9, 6);
        assert_eq!(list.top(), 4);
        assert_eq!(list.visible_range(50, false), 4..10);
        assert_eq!(list.set_caret(3), 0);
        assert_eq!(list.caret(), 3);
        assert_eq!(list.set_caret(10), ERR);
        let bar = list.scrollbar(50, false);
        assert_eq!(bar.range(), (0, 9));
        assert_eq!(bar.page(), 6);
        assert_eq!(bar.position(), 4);
    }
}
