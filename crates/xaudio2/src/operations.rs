// SPDX-License-Identifier: GPL-3.0-or-later

//! Deferred, engine-local operation sets.

use crate::consts::{XAUDIO2_MAX_VOLUME_LEVEL, XAUDIO2_MIN_FREQ_RATIO};
use crate::effects::ChainParameters;
use crate::engine::EngineId;
use crate::filter::{Filter, FilterParameters};
use crate::hresult::Error;
use crate::runtime::Runtime;
use crate::voice::{Voice, VoiceId, VoiceKind};

const MAX_PENDING_OPERATIONS: usize = 4096;

pub(crate) enum Operation {
    Start(VoiceId),
    /// The flag keeps the effects processing after the stop.
    Stop(VoiceId, bool),
    ExitLoop(VoiceId),
    Volume(VoiceId, f32),
    Frequency(VoiceId, f32),
    Channels(VoiceId, Vec<f32>),
    Matrix(VoiceId, VoiceId, Vec<f32>),
    Filter(VoiceId, FilterParameters),
    OutputFilter(VoiceId, VoiceId, FilterParameters),
    EffectEnable(VoiceId, usize, bool),
    EffectParameters(VoiceId, usize, Box<ChainParameters>),
}

impl Operation {
    fn voice(&self) -> VoiceId {
        match self {
            Self::Start(voice)
            | Self::Stop(voice, _)
            | Self::ExitLoop(voice)
            | Self::Volume(voice, _)
            | Self::Frequency(voice, _)
            | Self::Channels(voice, _)
            | Self::Matrix(voice, _, _)
            | Self::Filter(voice, _)
            | Self::OutputFilter(voice, _, _)
            | Self::EffectEnable(voice, _, _)
            | Self::EffectParameters(voice, _, _) => *voice,
        }
    }

    pub(crate) fn references(&self, voice: VoiceId) -> bool {
        self.voice() == voice
            || matches!(
                self,
                Self::Matrix(_, destination, _) | Self::OutputFilter(_, destination, _)
                    if *destination == voice
            )
    }

    /// Whether the operation names one of the current sends of a voice.
    pub(crate) fn is_send_setting_for(&self, voice: VoiceId) -> bool {
        matches!(self, Self::Matrix(from, _, _) | Self::OutputFilter(from, _, _) if *from == voice)
    }

    /// Whether the operation names an entry of the effect chain of a voice.
    pub(crate) fn is_effect_for(&self, voice: VoiceId) -> bool {
        matches!(
            self,
            Self::EffectEnable(from, _, _) | Self::EffectParameters(from, _, _) if *from == voice
        )
    }

    fn callback_immediate(&self) -> bool {
        // OnBufferStart documents synchronous volume/pitch changes. Model
        // channel and send volume controls the same way. The effect methods
        // document the same for their settings. Source Start, Stop,
        // ExitLoop and the filters wait for the following processing pass.
        matches!(
            self,
            Self::Volume(..)
                | Self::Frequency(..)
                | Self::Channels(..)
                | Self::Matrix(..)
                | Self::EffectEnable(..)
                | Self::EffectParameters(..)
        )
    }

    fn validate(&self, state: &Voice) -> Result<(), Error> {
        match self {
            Self::Start(..) | Self::Stop(..) | Self::ExitLoop(..)
                if !matches!(state.kind, VoiceKind::Source(_)) =>
            {
                Err(Error::InvalidCall("the voice is not a source voice"))
            }
            Self::Frequency(_, ratio) => {
                let VoiceKind::Source(source) = &state.kind else {
                    return Err(Error::InvalidCall("the voice is not a source voice"));
                };
                if !ratio.is_finite()
                    || *ratio < XAUDIO2_MIN_FREQ_RATIO
                    || *ratio > source.max_frequency_ratio
                {
                    return Err(Error::InvalidArg("the frequency ratio is out of range"));
                }
                Ok(())
            }
            Self::Volume(_, volume) => validate_gains(core::slice::from_ref(volume)),
            Self::Channels(_, volumes) => {
                if matches!(state.kind, VoiceKind::Mastering(_)) {
                    return Err(Error::InvalidCall(
                        "mastering voices have no per-channel gains",
                    ));
                }
                if volumes.len() != state.channel_volumes.len() {
                    return Err(Error::InvalidArg(
                        "the channel count does not match the voice",
                    ));
                }
                validate_gains(volumes)
            }
            Self::Matrix(_, destination, matrix) => {
                let send = state
                    .sends
                    .iter()
                    .find(|send| send.destination == *destination)
                    .ok_or(Error::InvalidCall("the output send no longer exists"))?;
                if matrix.len() != send.matrix.len() {
                    return Err(Error::InvalidArg(
                        "the output matrix dimensions do not match",
                    ));
                }
                validate_gains(matrix)
            }
            Self::Filter(_, parameters) => {
                if state.filter.is_none() {
                    return Err(Error::InvalidCall("the voice has no filter"));
                }
                parameters.validate()
            }
            Self::OutputFilter(_, destination, parameters) => {
                if !state
                    .sends
                    .iter()
                    .any(|send| send.destination == *destination && send.filter.is_some())
                {
                    return Err(Error::InvalidCall("the send has no filter"));
                }
                parameters.validate()
            }
            Self::EffectEnable(_, index, enabled) => {
                let slot = state
                    .effects
                    .get(*index)
                    .ok_or(Error::InvalidCall("the effect index is out of range"))?;
                if !enabled && slot.input != slot.output {
                    return Err(Error::InvalidCall(
                        "an effect that changes the channel count cannot be disabled",
                    ));
                }
                Ok(())
            }
            Self::EffectParameters(_, index, parameters) => {
                let slot = state
                    .effects
                    .get(*index)
                    .ok_or(Error::InvalidCall("the effect index is out of range"))?;
                if slot.kind != parameters.kind() {
                    return Err(Error::InvalidCall(
                        "the effect settings do not match the effect at this index",
                    ));
                }
                parameters.validate()
            }
            _ => Ok(()),
        }
    }

    fn record_requested(&self, state: &mut Voice) {
        match self {
            Self::Volume(_, volume) => state.requested_volume = *volume,
            Self::Frequency(_, ratio) => {
                if let VoiceKind::Source(source) = &mut state.kind {
                    source.requested_frequency_ratio = *ratio;
                }
            }
            Self::Channels(_, volumes) => state.requested_channel_volumes.clone_from(volumes),
            Self::Matrix(_, destination, matrix) => state
                .sends
                .iter_mut()
                .find(|send| send.destination == *destination)
                .expect("validated send")
                .requested_matrix
                .clone_from(matrix),
            _ => {}
        }
    }

    fn apply(&self, state: &mut Voice) {
        match self {
            Self::Start(_) => {
                if let VoiceKind::Source(source) = &mut state.kind {
                    source.started = true;
                    source.tails = false;
                }
            }
            Self::Stop(_, tails) => {
                if let VoiceKind::Source(source) = &mut state.kind {
                    source.started = false;
                    source.tails = *tails;
                    if !tails {
                        state.reset_processing();
                    }
                }
            }
            Self::ExitLoop(_) => {
                if let VoiceKind::Source(source) = &mut state.kind
                    && let Some(buffer) = source.queue.front_mut()
                    && let Some(loop_end) = buffer.loop_end
                    && buffer.cursor >= buffer.loop_begin
                    && buffer.cursor < loop_end
                {
                    buffer.exit_loop = true;
                }
            }
            Self::Volume(_, volume) => state.volume = *volume,
            Self::Frequency(_, ratio) => {
                if let VoiceKind::Source(source) = &mut state.kind {
                    source.frequency_ratio = *ratio;
                }
            }
            Self::Channels(_, volumes) => state.channel_volumes.clone_from(volumes),
            Self::Matrix(_, destination, matrix) => state
                .sends
                .iter_mut()
                .find(|send| send.destination == *destination)
                .expect("validated send")
                .matrix
                .clone_from(matrix),
            Self::Filter(_, parameters) => {
                set_filter(state.filter.as_mut(), *parameters);
            }
            Self::OutputFilter(_, destination, parameters) => {
                let send = state
                    .sends
                    .iter_mut()
                    .find(|send| send.destination == *destination)
                    .expect("validated send");
                set_filter(send.filter.as_mut(), *parameters);
            }
            Self::EffectEnable(_, index, enabled) => {
                let slot = &mut state.effects[*index];
                slot.enabled = *enabled;
                if !enabled {
                    slot.reset();
                }
            }
            Self::EffectParameters(_, index, parameters) => {
                state.effects[*index].parameters = Some(**parameters);
            }
        }
    }
}

fn set_filter(filter: Option<&mut Filter>, parameters: FilterParameters) {
    filter.expect("validated filter").parameters = parameters;
}

fn validate_gains(values: &[f32]) -> Result<(), Error> {
    if values
        .iter()
        .any(|value| !value.is_finite() || value.abs() > XAUDIO2_MAX_VOLUME_LEVEL)
    {
        return Err(Error::InvalidArg("a gain is non-finite or out of range"));
    }
    Ok(())
}

impl Runtime {
    pub(crate) fn voice(&self, voice: VoiceId) -> Result<&Voice, Error> {
        self.voices
            .get(voice.slot(), voice.generation())
            .ok_or(Error::InvalidCall("the voice handle is no longer valid"))
    }

    pub(crate) fn voice_mut(&mut self, voice: VoiceId) -> Result<&mut Voice, Error> {
        self.voices
            .get_mut(voice.slot(), voice.generation())
            .ok_or(Error::InvalidCall("the voice handle is no longer valid"))
    }

    /// Execute a model operation with the callback context of the calling
    /// guest thread. Ordinary callers pass false. This context is restored
    /// before the next guest service call, including during unwinding.
    pub fn with_operation_context<R>(
        &mut self,
        callback: bool,
        operation: impl FnOnce(&mut Runtime) -> R,
    ) -> R {
        let previous = std::mem::replace(&mut self.callback_operation_context, callback);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(self)));
        self.callback_operation_context = previous;
        match result {
            Ok(result) => result,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    pub(crate) fn schedule(
        &mut self,
        operation: Operation,
        operation_set: u32,
    ) -> Result<(), Error> {
        if operation_set == u32::MAX {
            return Err(Error::InvalidArg("invalid operation set identifier"));
        }
        let voice = operation.voice();
        let state = self.voice(voice)?;
        operation.validate(state)?;
        let engine = state.engine;
        let engine_state = self
            .engines
            .get(engine.slot(), engine.generation())
            .expect("live voice engine");
        let callback_immediate = self.callback_operation_context
            && operation.callback_immediate()
            && engine_state.processing_pass;
        let immediate = !engine_state.clock_running
            || (operation_set == 0
                && (callback_immediate
                    || (!engine_state.processing_pass && engine_state.next_pass.is_empty())));
        if !immediate
            && engine_state.pending.len() + engine_state.next_pass.len() >= MAX_PENDING_OPERATIONS
        {
            return Err(Error::OutOfMemory("too many pending operations"));
        }
        let state = self.voice_mut(voice)?;
        operation.record_requested(state);
        if immediate {
            operation.apply(state);
        } else {
            let engine = self
                .engines
                .get_mut(engine.slot(), engine.generation())
                .expect("live voice engine");
            if operation_set == 0 {
                engine.next_pass.push(operation);
            } else {
                engine.pending.push((operation_set, operation));
            }
        }
        Ok(())
    }

    /// Apply the previously committed next-pass commands and open a new
    /// processing pass. Stopped engines and engines without a mastering
    /// voice have no processing pass, returning false.
    pub fn begin_processing_pass(&mut self, engine: EngineId) -> Result<bool, Error> {
        let state = self
            .engines
            .get(engine.slot(), engine.generation())
            .ok_or(Error::InvalidCall("the engine handle is no longer valid"))?;
        if state.processing_pass {
            return Err(Error::InvalidCall(
                "an audio processing pass is already active",
            ));
        }
        if !state.clock_running || state.mastering.is_none() {
            return Ok(false);
        }
        for operation in &state.next_pass {
            operation.validate(self.voice(operation.voice())?)?;
        }
        let state = self
            .engines
            .get_mut(engine.slot(), engine.generation())
            .expect("validated engine");
        let operations = std::mem::take(&mut state.next_pass);
        state.processing_pass = true;
        state.pass_serial = state.pass_serial.wrapping_add(1);
        for operation in operations {
            operation.apply(self.voice_mut(operation.voice()).expect("validated voice"));
        }
        Ok(true)
    }

    /// Whether this live engine still has an open processing pass.
    /// A stopped or destroyed engine returns false.
    pub fn processing_pass_active(&self, engine: EngineId) -> bool {
        self.engines
            .get(engine.slot(), engine.generation())
            .is_some_and(|state| state.processing_pass && state.clock_running)
    }

    /// Finish an engine processing pass. Commands submitted during the pass
    /// remain queued until the following pass begins.
    pub fn end_processing_pass(&mut self, engine: EngineId) -> Result<(), Error> {
        let state = self
            .engines
            .get_mut(engine.slot(), engine.generation())
            .ok_or(Error::InvalidCall("the engine handle is no longer valid"))?;
        state.processing_pass = false;
        Ok(())
    }

    /// Stop a source immediately after a render fault, outside guest
    /// operation scheduling. The failed buffer remains available for
    /// diagnostics or an explicit flush, but pending starts are discarded.
    pub fn stop_failed_source(&mut self, voice: VoiceId) -> Result<(), Error> {
        let state = self.voice_mut(voice)?;
        let engine = state.engine;
        let VoiceKind::Source(source) = &mut state.kind else {
            return Err(Error::InvalidCall("the voice is not a source voice"));
        };
        source.started = false;
        source.tails = false;
        state.reset_processing();
        let engine = self
            .engines
            .get_mut(engine.slot(), engine.generation())
            .expect("live voice engine");
        let pending_start =
            |operation: &Operation| matches!(operation, Operation::Start(id) if *id == voice);
        engine
            .pending
            .retain(|(_, operation)| !pending_start(operation));
        engine
            .next_pass
            .retain(|operation| !pending_start(operation));
        Ok(())
    }

    /// Whether committing this set can start a voice on a running engine.
    pub fn commit_starts_voice(&self, engine: EngineId, operation_set: u32) -> Result<bool, Error> {
        if operation_set == u32::MAX {
            return Err(Error::InvalidArg("invalid operation set identifier"));
        }
        let state = self
            .engines
            .get(engine.slot(), engine.generation())
            .ok_or(Error::InvalidCall("the engine handle is no longer valid"))?;
        Ok(state.clock_running
            && state.pending.iter().any(|(set, operation)| {
                (operation_set == 0 || *set == operation_set)
                    && matches!(operation, Operation::Start(_))
            }))
    }

    /// Commits a deferred set atomically for the next processing pass, or
    /// applies it immediately if no current or pending pass is involved.
    /// A zero identifier commits all deferred sets in submission order.
    pub fn commit_changes(&mut self, engine: EngineId, operation_set: u32) -> Result<(), Error> {
        if operation_set == u32::MAX {
            return Err(Error::InvalidArg("invalid operation set identifier"));
        }
        let state = self
            .engines
            .get(engine.slot(), engine.generation())
            .ok_or(Error::InvalidCall("the engine handle is no longer valid"))?;
        let defer = state.clock_running && (state.processing_pass || !state.next_pass.is_empty());
        for (set, operation) in &state.pending {
            if operation_set == 0 || operation_set == *set {
                operation.validate(self.voice(operation.voice())?)?;
            }
        }
        let state = self
            .engines
            .get_mut(engine.slot(), engine.generation())
            .expect("validated engine");
        let (selected, remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut state.pending)
            .into_iter()
            .partition(|(set, _)| operation_set == 0 || operation_set == *set);
        state.pending = remaining;
        if defer {
            state
                .next_pass
                .extend(selected.into_iter().map(|(_, operation)| operation));
        } else {
            for (_, operation) in selected {
                operation.apply(self.voice_mut(operation.voice()).expect("validated voice"));
            }
        }
        Ok(())
    }

    /// StopEngine commits both already-committed next-pass commands and
    /// every uncommitted operation set atomically, in that order.
    pub(crate) fn commit_all_operations_now(&mut self, engine: EngineId) -> Result<(), Error> {
        let state = self
            .engines
            .get(engine.slot(), engine.generation())
            .ok_or(Error::InvalidCall("the engine handle is no longer valid"))?;
        for operation in state
            .next_pass
            .iter()
            .chain(state.pending.iter().map(|(_, operation)| operation))
        {
            operation.validate(self.voice(operation.voice())?)?;
        }
        let state = self
            .engines
            .get_mut(engine.slot(), engine.generation())
            .expect("validated engine");
        let mut selected = std::mem::take(&mut state.next_pass);
        selected.extend(
            std::mem::take(&mut state.pending)
                .into_iter()
                .map(|(_, operation)| operation),
        );
        for operation in selected {
            operation.apply(self.voice_mut(operation.voice()).expect("validated voice"));
        }
        Ok(())
    }

    /// Changes the filter of a source or submix voice that was created with
    /// one, immediately or as part of an operation set.
    pub fn set_filter_parameters(
        &mut self,
        voice: VoiceId,
        parameters: FilterParameters,
        operation_set: u32,
    ) -> Result<(), Error> {
        self.schedule(Operation::Filter(voice, parameters), operation_set)
    }

    /// The committed settings of a voice filter.
    pub fn filter_parameters(&self, voice: VoiceId) -> Result<FilterParameters, Error> {
        self.voice(voice)?
            .filter
            .as_ref()
            .map(|filter| filter.parameters)
            .ok_or(Error::InvalidCall("the voice has no filter"))
    }

    /// Changes the filter of one send that was created with one. Without a
    /// destination the voice must have exactly one send.
    pub fn set_output_filter_parameters(
        &mut self,
        voice: VoiceId,
        destination: Option<VoiceId>,
        parameters: FilterParameters,
        operation_set: u32,
    ) -> Result<(), Error> {
        let destination = self.matrix_destination(voice, destination)?;
        self.schedule(
            Operation::OutputFilter(voice, destination, parameters),
            operation_set,
        )
    }

    /// The committed settings of one output filter.
    pub fn output_filter_parameters(
        &self,
        voice: VoiceId,
        destination: Option<VoiceId>,
    ) -> Result<FilterParameters, Error> {
        let destination = self.matrix_destination(voice, destination)?;
        self.voice(voice)?
            .sends
            .iter()
            .find(|send| send.destination == destination)
            .and_then(|send| send.filter.as_ref())
            .map(|filter| filter.parameters)
            .ok_or(Error::InvalidCall("the send has no filter"))
    }

    /// Updates the source or submix channel gains, immediately or as a batch.
    pub fn set_channel_volumes(
        &mut self,
        voice: VoiceId,
        volumes: &[f32],
        operation_set: u32,
    ) -> Result<(), Error> {
        if volumes.len() > crate::consts::XAUDIO2_MAX_AUDIO_CHANNELS as usize {
            return Err(Error::InvalidArg("too many channel gains"));
        }
        self.schedule(Operation::Channels(voice, volumes.to_vec()), operation_set)
    }

    /// The committed channel gains used for audio processing.
    pub fn channel_volumes(&self, voice: VoiceId) -> Result<&[f32], Error> {
        let state = self.voice(voice)?;
        if matches!(state.kind, VoiceKind::Mastering(_)) {
            return Err(Error::InvalidCall(
                "mastering voices have no per-channel gains",
            ));
        }
        Ok(&state.channel_volumes)
    }

    /// The most recently requested channel gains, including deferred values.
    pub fn requested_channel_volumes(&self, voice: VoiceId) -> Result<&[f32], Error> {
        self.channel_volumes(voice)?;
        Ok(&self.voice(voice)?.requested_channel_volumes)
    }

    /// Sets a destination-major output matrix for an existing send.
    pub fn set_output_matrix(
        &mut self,
        voice: VoiceId,
        destination: Option<VoiceId>,
        source_channels: u32,
        destination_channels: u32,
        matrix: &[f32],
        operation_set: u32,
    ) -> Result<(), Error> {
        let destination = self.matrix_destination(voice, destination)?;
        if source_channels != self.voice_output_channels(voice)?
            || destination_channels != self.voice_format(destination)?.0
            || source_channels
                .checked_mul(destination_channels)
                .map(|count| count as usize)
                != Some(matrix.len())
        {
            return Err(Error::InvalidArg(
                "the output matrix dimensions do not match",
            ));
        }
        self.schedule(
            Operation::Matrix(voice, destination, matrix.to_vec()),
            operation_set,
        )
    }

    /// Most recently requested matrix, including deferred levels.
    pub fn requested_output_matrix(
        &self,
        voice: VoiceId,
        destination: Option<VoiceId>,
        source_channels: u32,
        destination_channels: u32,
    ) -> Result<&[f32], Error> {
        let destination = self.matrix_destination(voice, destination)?;
        if source_channels != self.voice_output_channels(voice)?
            || destination_channels != self.voice_format(destination)?.0
        {
            return Err(Error::InvalidArg(
                "the output matrix dimensions do not match",
            ));
        }
        Ok(&self
            .voice(voice)?
            .sends
            .iter()
            .find(|send| send.destination == destination)
            .expect("validated send")
            .requested_matrix)
    }
}
