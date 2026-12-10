// SPDX-License-Identifier: GPL-3.0-or-later

use crate::buffer::{Notifications, Ring};
use crate::{Error, LockRegions, MIX_RATE, Notification, PcmEncoding, PcmFormat, encode_frame};

/// Synthetic capture ring. Input is controlled by the caller, with no hardware access.
pub struct Capture {
    format: PcmFormat,
    ring: Ring,
    cursor: usize,
    phase: u64,
    capturing: bool,
    looping: bool,
    notifications: Notifications,
}
impl Capture {
    pub fn new(format: PcmFormat, bytes: usize) -> Result<Self, Error> {
        Ok(Self {
            format,
            ring: Ring::new(format, bytes)?,
            cursor: 0,
            phase: 0,
            capturing: false,
            looping: false,
            notifications: Notifications::default(),
        })
    }
    pub fn format(&self) -> PcmFormat {
        self.format
    }
    pub fn len(&self) -> usize {
        self.ring.len()
    }
    pub fn is_empty(&self) -> bool {
        false
    }
    pub fn start(&mut self, looping: bool) {
        if self.capturing {
            return;
        }
        self.notifications.at(self.cursor);
        self.capturing = true;
        self.looping = looping;
    }
    pub fn stop(&mut self) {
        if self.capturing {
            self.notifications.stop();
        }
        self.capturing = false;
    }
    pub fn is_capturing(&self) -> bool {
        self.capturing
    }
    pub fn is_looping(&self) -> bool {
        self.capturing && self.looping
    }
    pub fn cursors(&self) -> (usize, usize) {
        (self.cursor, self.cursor)
    }
    pub fn lock(&mut self, offset: usize, len: usize) -> Result<LockRegions, Error> {
        self.ring.lock(offset, len)
    }
    pub fn unlock(&mut self, lock: LockRegions) -> Result<(), Error> {
        self.ring.unlock(lock, false)
    }
    pub fn set_notifications(&mut self, positions: Vec<Notification>) -> Result<(), Error> {
        if self.capturing {
            return Err(Error::InvalidCall);
        }
        self.notifications.set(positions, self.len())
    }
    pub fn drain_notifications(&mut self) -> Vec<u64> {
        self.notifications.drain()
    }
    /// Advance capture across missed 48 kHz frames, filling the skipped
    /// source region with silence. Work is bounded by a single traversal.
    pub fn skip(&mut self, frames: u64) {
        if !self.capturing || frames == 0 {
            return;
        }
        let phase =
            u128::from(self.phase) + u128::from(frames) * u128::from(self.format.sample_rate);
        self.phase = (phase % u128::from(MIX_RATE)) as u64;
        let align = self.format.block_align();
        let size = self.len();
        let advance = phase / u128::from(MIX_RATE) * align as u128;
        let crossed = if self.looping {
            advance
        } else {
            advance.min((size - self.cursor) as u128)
        };
        let count = crossed.min(size as u128) as usize;
        let first = count.min(size - self.cursor);
        let silence = if self.format.encoding == PcmEncoding::U8 {
            128
        } else {
            0
        };
        let bytes = self.ring.bytes_mut();
        bytes[self.cursor..self.cursor + first].fill(silence);
        bytes[..count - first].fill(silence);
        self.notifications
            .cross(self.cursor, count, size, self.looping);
        self.cursor = ((self.cursor as u128 + crossed) % size as u128) as usize;
        if !self.looping && self.cursor == 0 && count != 0 {
            self.phase = 0;
            self.stop();
        }
    }
    /// Consume 48 kHz stereo input using deterministic zero-order sampling.
    pub fn feed(&mut self, frames: &[[f32; 2]]) -> Result<(), Error> {
        if frames.iter().flatten().any(|x| !x.is_finite()) {
            return Err(Error::InvalidArgument);
        }
        let align = self.format.block_align();
        let size = self.len();
        for &frame in frames {
            if !self.capturing {
                break;
            }
            self.phase += u64::from(self.format.sample_rate);
            while self.phase >= u64::from(MIX_RATE) {
                self.phase -= u64::from(MIX_RATE);
                encode_frame(
                    self.format,
                    frame,
                    &mut self.ring.bytes_mut()[self.cursor..self.cursor + align],
                )?;
                self.notifications
                    .cross(self.cursor, align, size, self.looping);
                self.cursor = (self.cursor + align) % size;
                if self.cursor == 0 && !self.looping {
                    self.phase = 0;
                    self.stop();
                    break;
                }
            }
        }
        Ok(())
    }
}
