// SPDX-License-Identifier: GPL-3.0-or-later

//! A bounded model of the XAudio2 audio API (#888).
//!
//! The crate models the part of XAudio2 a guest program can observe: the
//! lifetime of engines and voices, the buffer queue of a source voice, the
//! fixed sample clock, voice routing, filtering, mixing, the voice state and
//! the result codes the API reports. Every rule it applies is recorded in
//! docs/runtime/xaudio2.md, together with the rules that come from the public
//! XAudio2 documentation and the rules that are Xenora choices.
//!
//! The model stops at the boundary of the guest address space. Audio data is
//! named by a guest address and a byte count; the crate reads sample bytes only
//! through the caller-supplied bounded callback and never executes guest code.
//! Opening a native output device belongs to the separate audio crate.
//!
//! The evidence for this crate is its local test suite and the guest loader
//! integration tests; no commercial game or Microsoft DSP implementation is
//! claimed.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod buffer;
pub mod clock;
pub mod consts;
pub mod engine;
pub mod filter;
pub mod format;
pub mod hresult;
pub mod mixer;
mod operations;
mod routing;
pub mod runtime;
pub mod voice;

pub use buffer::{BufferDesc, Event, VoiceState};
pub use engine::EngineId;
pub use filter::{FilterParameters, FilterType};
pub use format::{SampleFormat, WaveFormat};
pub use hresult::Error;
pub use runtime::{Diagnostics, Runtime};
pub use voice::VoiceId;

/// The number of engines one runtime holds at a time.
pub const MAX_ENGINES: usize = 8;

/// The number of source voices one engine holds at a time.
pub const MAX_SOURCE_VOICES: usize = 256;

/// Largest number of submix voices per engine.
pub const MAX_SUBMIX_VOICES: usize = 64;

/// Largest number of explicitly routed destinations per voice.
pub const MAX_SENDS: usize = 32;
