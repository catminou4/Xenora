// SPDX-License-Identifier: GPL-3.0-or-later

//! The engine, its handle and the lifetime rules of engines and voices.
//!
//! The module holds the model of one XAudio2 engine and the calls that
//! create and destroy engines and voices. The rules come from the public
//! XAudio2 documentation and are recorded in docs/runtime/xaudio2.md.

use std::collections::VecDeque;

use crate::consts::{
    XAUDIO2_MAX_AUDIO_CHANNELS, XAUDIO2_MAX_FREQ_RATIO, XAUDIO2_MAX_SAMPLE_RATE,
    XAUDIO2_MIN_FREQ_RATIO, XAUDIO2_MIN_SAMPLE_RATE, XAUDIO2_QUANTUM_DENOMINATOR,
    XAUDIO2_VOICE_USEFILTER,
};
use crate::effects::EffectDescriptor;
use crate::filter::Filter;
use crate::format::WaveFormat;
use crate::hresult::Error;
use crate::operations::Operation;
use crate::routing::SendDescriptor;
use crate::runtime::Runtime;
use crate::voice::{MasteringState, SourceState, SubmixState, Voice, VoiceId, VoiceKind};
use crate::{MAX_ENGINES, MAX_SOURCE_VOICES};

/// A handle to an engine.
///
/// The handle is a slot number and a generation, so releasing an engine and
/// creating a new one in the same slot leaves the old handle stale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EngineId {
    slot: u32,
    generation: u32,
}

impl EngineId {
    /// Builds the handle of the engine in a slot with a generation.
    pub(crate) fn new(slot: u32, generation: u32) -> Self {
        EngineId { slot, generation }
    }

    /// The slot the engine lives in.
    pub(crate) fn slot(&self) -> u32 {
        self.slot
    }

    /// The generation the engine has in its slot.
    pub(crate) fn generation(&self) -> u32 {
        self.generation
    }
}

fn voice_filter(flags: u32) -> Option<Filter> {
    (flags & XAUDIO2_VOICE_USEFILTER != 0).then(Filter::default)
}

/// The state of one engine.
pub(crate) struct Engine {
    /// The audio processor the guest asked for.
    #[allow(dead_code)]
    pub processor: u32,
    /// Whether the engine clock runs. The clock of a real engine runs until
    /// the guest stops it, so a new engine starts with it running.
    pub clock_running: bool,
    /// The mastering voice of the engine, if it has one.
    pub mastering: Option<VoiceId>,
    /// The source voices of the engine.
    pub sources: Vec<VoiceId>,
    pub submixes: Vec<VoiceId>,
    pub pending: Vec<(u32, Operation)>,
    /// Committed commands waiting for the next processing pass.
    pub next_pass: Vec<Operation>,
    pub processing_pass: bool,
    /// Counts processing passes, so that meters can add up their segments.
    pub pass_serial: u64,
    /// Device-rate timeline retained across render spans.
    pub rendered_frames: u64,
}

impl Runtime {
    /// Creates an engine.
    ///
    /// The public documentation allows flags on the engine; none of them is
    /// modelled, so a nonzero flag is refused. The processor is recorded.
    /// The runtime holds a bounded number of engines.
    pub fn create_engine(&mut self, flags: u32, processor: u32) -> Result<EngineId, Error> {
        if flags != 0 {
            return Err(Error::NotImplemented("engine flags are not implemented"));
        }
        if self.engines.live() >= MAX_ENGINES {
            return Err(Error::OutOfMemory("the engine limit is reached"));
        }
        let engine = Engine {
            processor,
            clock_running: true,
            mastering: None,
            sources: Vec::new(),
            submixes: Vec::new(),
            pending: Vec::new(),
            next_pass: Vec::new(),
            processing_pass: false,
            pass_serial: 0,
            rendered_frames: 0,
        };
        let (slot, generation) = self.engines.insert(engine);
        Ok(EngineId::new(slot, generation))
    }

    /// Releases an engine and every voice and buffer it owns.
    pub fn release_engine(&mut self, engine: EngineId) -> Result<(), Error> {
        let (sources, submixes, mastering) = {
            let state = self
                .engines
                .get(engine.slot, engine.generation)
                .ok_or(Error::InvalidCall("the engine handle is no longer valid"))?;
            (
                state.sources.clone(),
                state.submixes.clone(),
                state.mastering,
            )
        };
        for voice in sources.into_iter().chain(submixes).chain(mastering) {
            if let Some(state) = self.voices.remove(voice.slot()) {
                self.retire_chain(state.effects);
            }
        }
        self.engines.remove(engine.slot);
        Ok(())
    }

    /// Creates the mastering voice of an engine.
    ///
    /// The argument list follows the public
    /// IXAudio2MasteringVoice::CreateMasteringVoice call, so it is longer
    /// than the usual limit on arguments.
    #[allow(clippy::too_many_arguments)]
    pub fn create_mastering_voice(
        &mut self,
        engine: EngineId,
        channels: u32,
        sample_rate: u32,
        flags: u32,
        device_id: u64,
        effect_chain: u64,
        stream_category: u32,
    ) -> Result<VoiceId, Error> {
        if flags != 0 || device_id != 0 || effect_chain != 0 {
            return Err(Error::NotImplemented(
                "mastering voice flags, device id and effect chains are not implemented",
            ));
        }
        let channels = match channels {
            0 => 2,
            1 | 2 | 6 => channels,
            3..=5 | 7..=XAUDIO2_MAX_AUDIO_CHANNELS => {
                return Err(Error::NotImplemented(
                    "only mono, stereo and 5.1 mastering voices are modelled",
                ));
            }
            _ => return Err(Error::InvalidArg("the channel count is out of range")),
        };
        let sample_rate = match sample_rate {
            0 => 48_000,
            44_100 | 48_000 => sample_rate,
            rate if (XAUDIO2_MIN_SAMPLE_RATE..=XAUDIO2_MAX_SAMPLE_RATE).contains(&rate)
                && rate % XAUDIO2_QUANTUM_DENOMINATOR == 0 =>
            {
                return Err(Error::NotImplemented(
                    "only 44100 and 48000 hertz mastering voices are modelled",
                ));
            }
            _ => return Err(Error::InvalidArg("the sample rate is out of range")),
        };
        let engine_state = self
            .engines
            .get_mut(engine.slot, engine.generation)
            .ok_or(Error::InvalidCall("the engine handle is no longer valid"))?;
        if engine_state.mastering.is_some() {
            return Err(Error::InvalidCall(
                "the engine already has a mastering voice",
            ));
        }
        let state = MasteringState {
            channels,
            sample_rate,
            stream_category,
        };
        let (slot, generation) =
            self.voices
                .insert(Voice::new(VoiceKind::Mastering(state), engine, channels));
        let handle = VoiceId::new(slot, generation);
        engine_state.mastering = Some(handle);
        Ok(handle)
    }

    /// Creates a source voice on an engine.
    ///
    /// The argument list follows the public IXAudio2SourceVoice::CreateSourceVoice
    /// call, so it is longer than the usual limit on arguments. The voice
    /// needs a live mastering voice to send to, and the runtime holds a
    /// bounded number of source voices per engine.
    #[allow(clippy::too_many_arguments)]
    pub fn create_source_voice(
        &mut self,
        engine: EngineId,
        format: &WaveFormat,
        flags: u32,
        max_frequency_ratio: f32,
        callback: u64,
        send_list: u64,
        effect_chain: u64,
    ) -> Result<VoiceId, Error> {
        format.validate()?;
        let engine_state = self
            .engines
            .get_mut(engine.slot, engine.generation)
            .ok_or(Error::InvalidCall("the engine handle is no longer valid"))?;
        let mastering = engine_state
            .mastering
            .ok_or(Error::InvalidCall("the engine has no mastering voice"))?;
        if self
            .voices
            .get(mastering.slot(), mastering.generation())
            .is_none()
        {
            return Err(Error::InvalidCall("the engine has no mastering voice"));
        }
        if flags & !XAUDIO2_VOICE_USEFILTER != 0 {
            return Err(Error::NotImplemented(
                "source voice flags other than XAUDIO2_VOICE_USEFILTER are not implemented",
            ));
        }
        if callback != 0 || send_list != 0 || effect_chain != 0 {
            return Err(Error::NotImplemented(
                "source voice callbacks, send lists and effect chains are not implemented",
            ));
        }
        if !max_frequency_ratio.is_finite()
            || max_frequency_ratio < XAUDIO2_MIN_FREQ_RATIO
            || max_frequency_ratio > XAUDIO2_MAX_FREQ_RATIO
        {
            return Err(Error::InvalidArg(
                "the maximum frequency ratio is out of range",
            ));
        }
        if engine_state.sources.len() >= MAX_SOURCE_VOICES {
            return Err(Error::OutOfMemory("the source voice limit is reached"));
        }
        let state = SourceState {
            tails: false,
            format: *format,
            max_frequency_ratio,
            frequency_ratio: 1.0f32.min(max_frequency_ratio),
            requested_frequency_ratio: 1.0f32.min(max_frequency_ratio),
            started: false,
            samples_played: 0,
            frame_remainder: 0,
            mix_phase: 0,
            mix_rate: crate::mixer::OUTPUT_RATE,
            callbacks_enabled: false,
            pending_advance: 0,
            previous_frame: None,
            queue: VecDeque::new(),
            pending_xma: Vec::new(),
        };
        let mut voice = Voice::new(VoiceKind::Source(state), engine, u32::from(format.channels));
        voice.filter = voice_filter(flags);
        let (slot, generation) = self.voices.insert(voice);
        let handle = VoiceId::new(slot, generation);
        engine_state.sources.push(handle);
        self.set_output_voices(handle, None)?;
        Ok(handle)
    }

    /// Creates a submix voice. The default output is the mastering voice.
    pub fn create_submix_voice(
        &mut self,
        engine: EngineId,
        channels: u32,
        sample_rate: u32,
        flags: u32,
        stage: u32,
    ) -> Result<VoiceId, Error> {
        if flags & !XAUDIO2_VOICE_USEFILTER != 0 {
            return Err(Error::NotImplemented(
                "submix flags other than XAUDIO2_VOICE_USEFILTER are not implemented",
            ));
        }
        if channels == 0
            || channels > XAUDIO2_MAX_AUDIO_CHANNELS
            || !(XAUDIO2_MIN_SAMPLE_RATE..=XAUDIO2_MAX_SAMPLE_RATE).contains(&sample_rate)
            || !sample_rate.is_multiple_of(XAUDIO2_QUANTUM_DENOMINATOR)
        {
            return Err(Error::InvalidArg("invalid submix format"));
        }
        if !matches!(channels, 1 | 2 | 6) {
            return Err(Error::NotImplemented("unsupported submix channel count"));
        }
        let state = self
            .engines
            .get_mut(engine.slot, engine.generation)
            .ok_or(Error::InvalidCall("the engine handle is no longer valid"))?;
        if state.mastering.is_none() {
            return Err(Error::InvalidCall("the engine has no mastering voice"));
        }
        if state.submixes.len() >= crate::MAX_SUBMIX_VOICES {
            return Err(Error::OutOfMemory("the submix voice limit is reached"));
        }
        let submix = SubmixState {
            channels,
            sample_rate,
            stage,
        };
        let mut voice = Voice::new(VoiceKind::Submix(submix), engine, channels);
        voice.filter = voice_filter(flags);
        let (slot, generation) = self.voices.insert(voice);
        let handle = VoiceId::new(slot, generation);
        state.submixes.push(handle);
        self.set_output_voices(handle, None)?;
        Ok(handle)
    }

    /// Destroys an unreferenced voice and discards its pending operations.
    pub fn destroy_voice(&mut self, voice: VoiceId) -> Result<(), Error> {
        let state = self
            .voices
            .get(voice.slot(), voice.generation())
            .ok_or(Error::InvalidCall("the voice handle is no longer valid"))?;
        let (engine, mastering) = (state.engine, matches!(state.kind, VoiceKind::Mastering(_)));
        let engine_state = self
            .engines
            .get_mut(engine.slot, engine.generation)
            .ok_or(Error::InvalidCall("the engine handle is no longer valid"))?;
        if mastering && (!engine_state.sources.is_empty() || !engine_state.submixes.is_empty()) {
            return Err(Error::InvalidCall("the engine still has other voices"));
        }
        if self
            .voices
            .values()
            .any(|state| state.sends.iter().any(|send| send.destination == voice))
        {
            return Err(Error::InvalidCall(
                "a live voice still sends to this destination",
            ));
        }
        let removed = self.voices.remove(voice.slot()).expect("live voice");
        engine_state
            .pending
            .retain(|(_, operation)| !operation.references(voice));
        engine_state
            .next_pass
            .retain(|operation| !operation.references(voice));
        if mastering {
            engine_state.mastering = None;
        } else {
            engine_state.sources.retain(|source| *source != voice);
            engine_state.submixes.retain(|submix| *submix != voice);
        }
        self.retire_chain(removed.effects);
        Ok(())
    }

    /// Creates a source voice with a send list and an effect chain. The chain
    /// fixes the channel count the voice produces. Nothing is created when any
    /// argument is refused.
    pub fn create_source_voice_with(
        &mut self,
        engine: EngineId,
        format: &WaveFormat,
        flags: u32,
        max_frequency_ratio: f32,
        sends: Option<&[SendDescriptor]>,
        effects: Option<&[EffectDescriptor]>,
    ) -> Result<VoiceId, Error> {
        let voice =
            self.create_source_voice(engine, format, flags, max_frequency_ratio, 0, 0, 0)?;
        self.configure_or_destroy(voice, sends, effects)
    }

    /// Creates a submix voice with a send list and an effect chain.
    #[allow(clippy::too_many_arguments)]
    pub fn create_submix_voice_with(
        &mut self,
        engine: EngineId,
        channels: u32,
        sample_rate: u32,
        flags: u32,
        stage: u32,
        sends: Option<&[SendDescriptor]>,
        effects: Option<&[EffectDescriptor]>,
    ) -> Result<VoiceId, Error> {
        let voice = self.create_submix_voice(engine, channels, sample_rate, flags, stage)?;
        self.configure_or_destroy(voice, sends, effects)
    }

    /// Creates a mastering voice with an effect chain, which must produce the
    /// channel count of the voice.
    #[allow(clippy::too_many_arguments)]
    pub fn create_mastering_voice_with(
        &mut self,
        engine: EngineId,
        channels: u32,
        sample_rate: u32,
        flags: u32,
        device_id: u64,
        stream_category: u32,
        effects: Option<&[EffectDescriptor]>,
    ) -> Result<VoiceId, Error> {
        let voice = self.create_mastering_voice(
            engine,
            channels,
            sample_rate,
            flags,
            device_id,
            0,
            stream_category,
        )?;
        if let Some(effects) = effects {
            let (channels, rate) = self.voice_format(voice)?;
            let installed = self
                .validate_chain(Some(voice), effects, channels, rate)
                .and_then(|produced| {
                    if produced != channels {
                        return Err(Error::InvalidArg(
                            "a mastering chain must keep the channel count",
                        ));
                    }
                    self.install_chain(voice, effects)
                });
            if let Err(error) = installed {
                self.destroy_voice(voice)?;
                return Err(error);
            }
        }
        Ok(voice)
    }

    fn configure_or_destroy(
        &mut self,
        voice: VoiceId,
        sends: Option<&[SendDescriptor]>,
        effects: Option<&[EffectDescriptor]>,
    ) -> Result<VoiceId, Error> {
        if let Err(error) = self.configure_new_voice(voice, sends, effects) {
            self.destroy_voice(voice)?;
            return Err(error);
        }
        Ok(voice)
    }

    fn configure_new_voice(
        &mut self,
        voice: VoiceId,
        sends: Option<&[SendDescriptor]>,
        effects: Option<&[EffectDescriptor]>,
    ) -> Result<(), Error> {
        // The sends decide the processing rate of a source voice.
        self.set_output_sends(voice, sends)?;
        let Some(effects) = effects else {
            return Ok(());
        };
        let input = self.voice_format(voice)?.0;
        let rate = self.processing_rate(voice)?;
        let output = self.validate_chain(Some(voice), effects, input, rate)?;
        let state = self.voice_mut(voice)?;
        state.output_channels = output;
        state.channel_volumes = vec![1.0; output as usize];
        state.requested_channel_volumes = vec![1.0; output as usize];
        self.install_chain(voice, effects)?;
        // The default matrices depend on the produced channel count.
        self.set_output_sends(voice, sends)
    }

    /// The creation flags of a voice that the model keeps.
    pub fn voice_flags(&self, voice: VoiceId) -> Result<u32, Error> {
        Ok(self
            .voice(voice)?
            .filter
            .as_ref()
            .map_or(0, |_| XAUDIO2_VOICE_USEFILTER))
    }

    /// The channel count a voice produces after its effect chain.
    pub fn voice_output_channels(&self, voice: VoiceId) -> Result<u32, Error> {
        Ok(self.voice(voice)?.output_channels)
    }

    /// The engine a voice belongs to.
    pub fn engine_of(&self, voice: VoiceId) -> Result<EngineId, Error> {
        let state = self
            .voices
            .get(voice.slot(), voice.generation())
            .ok_or(Error::InvalidCall("the voice handle is no longer valid"))?;
        Ok(state.engine)
    }

    /// The channel count and sample rate of a mastering voice.
    pub fn mastering_format(&self, voice: VoiceId) -> Result<(u32, u32), Error> {
        let state = self
            .voices
            .get(voice.slot(), voice.generation())
            .ok_or(Error::InvalidCall("the voice handle is no longer valid"))?;
        match &state.kind {
            VoiceKind::Mastering(mastering) => Ok((mastering.channels, mastering.sample_rate)),
            _ => Err(Error::InvalidCall("the voice is not a mastering voice")),
        }
    }

    /// The channel count and sample rate of a voice.
    ///
    /// A mastering voice reports the format of the engine it mixes to, and a
    /// source voice the format the guest created it with.
    pub fn voice_format(&self, voice: VoiceId) -> Result<(u32, u32), Error> {
        let state = self
            .voices
            .get(voice.slot(), voice.generation())
            .ok_or(Error::InvalidCall("the voice handle is no longer valid"))?;
        Ok(match &state.kind {
            VoiceKind::Mastering(mastering) => (mastering.channels, mastering.sample_rate),
            VoiceKind::Submix(submix) => (submix.channels, submix.sample_rate),
            VoiceKind::Source(source) => {
                (u32::from(source.format.channels), source.format.sample_rate)
            }
        })
    }
}
