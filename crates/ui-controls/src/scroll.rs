// SPDX-License-Identifier: GPL-3.0-or-later

//! Standard scrollbar range arithmetic and track geometry.
//!
//! The position rule follows Microsoft's
//! [`SetScrollInfo`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setscrollinfo)
//! contract: a page takes part of the range, so the largest reachable
//! position is `max - page + 1` when a page is set, and `max` otherwise. The
//! scroll-bar codes are the documented `SB_*` values that `WM_HSCROLL` and
//! `WM_VSCROLL` carry.

/// `SB_LINEUP`.
pub const SB_LINEUP: i32 = 0;
/// `SB_LINEDOWN`.
pub const SB_LINEDOWN: i32 = 1;
/// `SB_PAGEUP`.
pub const SB_PAGEUP: i32 = 2;
/// `SB_PAGEDOWN`.
pub const SB_PAGEDOWN: i32 = 3;
/// `SB_THUMBPOSITION`.
pub const SB_THUMBPOSITION: i32 = 4;
/// `SB_THUMBTRACK`.
pub const SB_THUMBTRACK: i32 = 5;
/// `SB_TOP`.
pub const SB_TOP: i32 = 6;
/// `SB_BOTTOM`.
pub const SB_BOTTOM: i32 = 7;
/// `SB_ENDSCROLL`.
pub const SB_ENDSCROLL: i32 = 8;

/// Smallest thumb length in pixels, so a long range still shows a grippable
/// thumb.
pub const MINIMUM_THUMB_LENGTH: i32 = 8;

/// Which way the scrollbar runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Vertical,
    Horizontal,
}

/// The parts of a scrollbar track that a pointer can hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollBarPart {
    DecrementArrow,
    IncrementArrow,
    Thumb,
    PageDecrement,
    PageIncrement,
}

impl ScrollBarPart {
    /// The `SB_*` code a click on this part sends.
    pub fn command(self) -> i32 {
        match self {
            Self::DecrementArrow => SB_LINEUP,
            Self::IncrementArrow => SB_LINEDOWN,
            Self::PageDecrement => SB_PAGEUP,
            Self::PageIncrement => SB_PAGEDOWN,
            Self::Thumb => SB_THUMBTRACK,
        }
    }
}

/// A track rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct TrackRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// A scrollbar's range, page and position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollBar {
    minimum: i32,
    maximum: i32,
    page: u32,
    position: i32,
}

impl Default for ScrollBar {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollBar {
    /// A disabled bar: `GetScrollRange` returns 0,0 and the position is 0.
    pub fn new() -> Self {
        Self {
            minimum: 0,
            maximum: 0,
            page: 0,
            position: 0,
        }
    }

    pub fn range(&self) -> (i32, i32) {
        (self.minimum, self.maximum)
    }

    pub fn page(&self) -> u32 {
        self.page
    }

    pub fn position(&self) -> i32 {
        self.position
    }

    pub fn is_enabled(&self) -> bool {
        self.minimum < self.maximum
    }

    /// The largest position the range allows.
    pub fn maximum_position(&self) -> i32 {
        if self.page == 0 {
            self.maximum
        } else {
            let page = i32::try_from(self.page).unwrap_or(i32::MAX);
            self.maximum.saturating_sub(page).saturating_add(1)
        }
        .max(self.minimum)
    }

    /// `SetScrollInfo`: replace the range and page, then clamp the position.
    ///
    /// A minimum greater than the maximum is refused, because Windows accepts
    /// only an ordered range.
    pub fn set_range(&mut self, minimum: i32, maximum: i32, page: u32) -> bool {
        if minimum > maximum {
            return false;
        }
        self.minimum = minimum;
        self.maximum = maximum;
        self.page = page;
        self.position = self.position.clamp(minimum, self.maximum_position());
        true
    }

    /// `SetScrollPos`: move the thumb, clamped to the reachable range.
    pub fn set_position(&mut self, position: i32) -> i32 {
        self.position = position.clamp(self.minimum, self.maximum_position());
        self.position
    }

    /// Apply one `SB_*` code. `track` is the requested position for
    /// `SB_THUMBPOSITION` and `SB_THUMBTRACK`.
    ///
    /// Returns whether the position changed. `SB_ENDSCROLL` never moves it.
    pub fn scroll(&mut self, code: i32, track: Option<i32>) -> bool {
        if !self.is_enabled() {
            return false;
        }
        let page = i32::try_from(self.page).unwrap_or(i32::MAX);
        let target = match code {
            SB_LINEUP => self.position.saturating_sub(1),
            SB_LINEDOWN => self.position.saturating_add(1),
            SB_PAGEUP => self.position.saturating_sub(page.max(1)),
            SB_PAGEDOWN => self.position.saturating_add(page.max(1)),
            SB_THUMBPOSITION | SB_THUMBTRACK => match track {
                Some(position) => position,
                None => return false,
            },
            SB_TOP => self.minimum,
            SB_BOTTOM => self.maximum_position(),
            _ => return false,
        };
        let previous = self.position;
        self.set_position(target);
        self.position != previous
    }

    /// The thumb rectangle inside a track rectangle, in pixels.
    ///
    /// Returns `None` for a disabled bar or a track too short to hold a thumb
    /// and the two arrow buttons.
    pub fn thumb_rect(
        &self,
        track: TrackRect,
        orientation: Orientation,
    ) -> Option<(i32, i32, i32, i32)> {
        if !self.is_enabled() {
            return None;
        }
        let length = match orientation {
            Orientation::Vertical => track.height,
            Orientation::Horizontal => track.width,
        };
        if length < MINIMUM_THUMB_LENGTH {
            return None;
        }
        let span = i64::from(self.maximum) - i64::from(self.minimum) + 1;
        let page = i64::from(self.page.max(1)).min(span);
        let thumb = ((i64::from(length) * page / span) as i32).clamp(MINIMUM_THUMB_LENGTH, length);
        let travel = length - thumb;
        let offset = if span <= page {
            0
        } else {
            let position = i64::from(self.position - self.minimum);
            let range = i64::from(self.maximum_position() - self.minimum);
            if range <= 0 {
                0
            } else {
                (i64::from(travel) * position / range) as i32
            }
        };
        Some(match orientation {
            Orientation::Vertical => (track.x, track.y + offset, track.width, thumb),
            Orientation::Horizontal => (track.x + offset, track.y, thumb, track.height),
        })
    }

    /// Hit-test a point inside a track rectangle.
    pub fn hit_test(
        &self,
        track: TrackRect,
        orientation: Orientation,
        x: i32,
        y: i32,
    ) -> Option<ScrollBarPart> {
        let arrow = 16;
        let (length, along_left, across_left, across_length) = match orientation {
            Orientation::Vertical => (track.height, track.y, track.x, track.width),
            Orientation::Horizontal => (track.width, track.x, track.y, track.height),
        };
        let along = match orientation {
            Orientation::Vertical => y,
            Orientation::Horizontal => x,
        };
        let across = match orientation {
            Orientation::Vertical => x,
            Orientation::Horizontal => y,
        };
        if length < arrow * 2
            || along_left > along
            || along >= along_left + length
            || across_left > across
            || across >= across_left + across_length
        {
            return None;
        }
        if along < along_left + arrow {
            return Some(ScrollBarPart::DecrementArrow);
        }
        if along >= along_left + length - arrow {
            return Some(ScrollBarPart::IncrementArrow);
        }
        let (thumb_x, thumb_y, thumb_width, thumb_height) = self.thumb_rect(track, orientation)?;
        let (thumb_start, thumb_length, position) = match orientation {
            Orientation::Vertical => (thumb_y, thumb_height, y),
            Orientation::Horizontal => (thumb_x, thumb_width, x),
        };
        if position >= thumb_start && position < thumb_start + thumb_length {
            return Some(ScrollBarPart::Thumb);
        }
        if position < thumb_start {
            Some(ScrollBarPart::PageDecrement)
        } else {
            Some(ScrollBarPart::PageIncrement)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_position_stops_before_the_page_end() {
        let mut bar = ScrollBar::new();
        assert!(!bar.is_enabled());
        assert!(!bar.scroll(SB_LINEDOWN, None));
        assert!(bar.set_range(0, 100, 10));
        assert_eq!(bar.maximum_position(), 91);
        assert_eq!(bar.set_position(500), 91);
        assert_eq!(bar.set_position(-5), 0);
        assert!(bar.scroll(SB_BOTTOM, None));
        assert_eq!(bar.position(), 91);
        assert!(bar.scroll(SB_LINEUP, None));
        assert_eq!(bar.position(), 90);
        assert!(bar.scroll(SB_THUMBTRACK, Some(45)));
        assert_eq!(bar.position(), 45);
        assert!(!bar.scroll(SB_ENDSCROLL, None));
    }

    #[test]
    fn a_zero_page_reaches_the_maximum() {
        let mut bar = ScrollBar::new();
        assert!(bar.set_range(-50, 50, 0));
        assert_eq!(bar.maximum_position(), 50);
        assert!(bar.scroll(SB_PAGEDOWN, None));
        assert_eq!(bar.position(), 1);
        assert!(bar.scroll(SB_TOP, None));
        assert_eq!(bar.position(), -50);
        assert!(!bar.set_range(10, 0, 0));
        assert_eq!(bar.range(), (-50, 50));
    }

    #[test]
    fn the_thumb_tracks_and_hit_tests() {
        let mut bar = ScrollBar::new();
        bar.set_range(0, 99, 10);
        let track = TrackRect {
            x: 0,
            y: 0,
            width: 16,
            height: 100,
        };
        let (x, y, width, height) = bar.thumb_rect(track, Orientation::Vertical).unwrap();
        assert_eq!((x, width, height), (0, 16, 10));
        assert_eq!(y, 0);
        bar.set_position(45);
        let (_, y, _, _) = bar.thumb_rect(track, Orientation::Vertical).unwrap();
        assert!(y > 0 && y < 90);
        assert_eq!(
            bar.hit_test(track, Orientation::Vertical, 8, 4),
            Some(ScrollBarPart::DecrementArrow)
        );
        assert_eq!(
            bar.hit_test(track, Orientation::Vertical, 8, 95),
            Some(ScrollBarPart::IncrementArrow)
        );
        assert_eq!(
            bar.hit_test(track, Orientation::Vertical, 8, y + 1),
            Some(ScrollBarPart::Thumb)
        );
        assert_eq!(ScrollBarPart::Thumb.command(), SB_THUMBTRACK);
        assert_eq!(
            bar.hit_test(track, Orientation::Vertical, 8, 30),
            Some(ScrollBarPart::PageDecrement)
        );
        assert_eq!(
            bar.hit_test(track, Orientation::Vertical, 8, 200),
            None
        );
    }
}
