// SPDX-License-Identifier: GPL-3.0-or-later

//! Deterministic DirectSound PCM buffer model. All mixing is host-side and
//! capture consumes caller-supplied synthetic samples.

#![forbid(unsafe_code)]

mod buffer;
mod capture;
mod effect;
mod pcm;
pub mod riff;
mod spatial;

pub use buffer::{Buffer, LockRegions, Notification, STOP_NOTIFICATION};
pub use capture::Capture;
pub use effect::Effect;
pub use pcm::{PcmEncoding, PcmFormat, decode_frame, encode_frame};
pub use spatial::{Listener, Spatial};

pub const MIX_RATE: u32 = 48_000;
pub const MAX_BUFFER_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_NOTIFICATIONS: usize = 64;

/// A rejected operation leaves the buffer's state intact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidArgument,
    InvalidCall,
    Busy,
    Limit,
    Unsupported,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}
