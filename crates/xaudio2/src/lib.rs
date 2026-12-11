// SPDX-License-Identifier: GPL-3.0-or-later

//! A bounded model of the XAudio2 audio API (#888).
//!
//! The crate models the part of XAudio2 a guest program can observe: the
//! lifetime of engines and voices, the buffer queue of a source voice, the
//! sample clock, the voice state and the result codes the API reports. It
//! renders the voice graph, with its filters and built-in effects, to samples
//! in memory. Every rule it applies is recorded in docs/runtime/xaudio2.md,
//! together with the rules that come from the public XAudio2 documentation and
//! the rules that are Xenora choices.
//!
//! The model never touches guest memory itself: audio data is named by a
//! guest address and a byte count, and the caller of the renderer supplies the
//! read. It loads no guest code, so effects that a guest implements are
//! refused.
//!
//! Nothing here plays through a device and nothing here runs guest code. The
//! evidence for this crate is its local test suite.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod buffer;
pub mod clock;
pub mod consts;
mod effects;
pub mod engine;
mod filter;
pub mod format;
pub mod hresult;
pub mod mixer;
mod operations;
mod routing;
pub mod runtime;
pub mod voice;
pub mod x3daudio;
pub mod xma;
pub mod xma_decoder;

pub use buffer::{BufferDesc, Event, VoiceState};
pub use effects::{
    EchoParameters, EffectDescriptor, EffectId, EffectKind, EffectReadout, EqParameters,
    LimiterParameters, MAX_EFFECT_INSTANCES, MAX_EFFECTS_PER_VOICE, MeterLevels, ReverbParameters,
};
pub use engine::EngineId;
pub use filter::{FilterParameters, FilterType};
pub use format::{SampleFormat, WaveFormat, Xma2Format};
pub use hresult::Error;
pub use routing::SendDescriptor;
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
