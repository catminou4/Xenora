// SPDX-License-Identifier: GPL-3.0-or-later

//! Voice handles and the state a source voice keeps while it plays.
//!
//! The module holds the model of one voice: the mastering voice that carries
//! the format of an engine, and the source voice that owns the buffer queue
//! and the fixed sample clock.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::Arc;

use crate::buffer::{BufferDesc, Event};
use crate::consts::{XAUDIO2_END_OF_STREAM, XAUDIO2_LOOP_INFINITE};
use crate::effects::ChainSlot;
use crate::engine::EngineId;
use crate::filter::Filter;
use crate::format::{SampleFormat, WaveFormat, Xma2Format};
use crate::hresult::Error;
use crate::mixer::MixHistory;
use crate::xma::{XmaError, XmaPacketReader};
use crate::xma_decoder::{XmaDecodeError, XmaDecoder};

/// One live voice.
pub(crate) struct Voice {
    /// What kind of voice this is.
    pub kind: VoiceKind,
    /// The engine the voice belongs to.
    pub engine: EngineId,
    pub volume: f32,
    pub requested_volume: f32,
    /// Channels leaving the effect chain, fixed when the voice is created.
    pub output_channels: u32,
    /// The voice filter, present when the voice was created with one.
    pub filter: Option<Filter>,
    /// The effect chain, in processing order.
    pub effects: Vec<ChainSlot>,
    pub channel_volumes: Vec<f32>,
    pub requested_channel_volumes: Vec<f32>,
    pub sends: Vec<Send>,
    pub mix_history: MixHistory,
}

impl Voice {
    pub(crate) fn new(kind: VoiceKind, engine: EngineId, channels: u32) -> Self {
        let channel_volumes = vec![1.0; channels as usize];
        Self {
            kind,
            engine,
            volume: 1.0,
            requested_volume: 1.0,
            output_channels: channels,
            filter: None,
            effects: Vec::new(),
            requested_channel_volumes: channel_volumes.clone(),
            channel_volumes,
            sends: Vec::new(),
            mix_history: MixHistory::default(),
        }
    }

    /// A working copy of the filters and effects, so that a failed render
    /// leaves their memory untouched. Voices without any have none.
    pub(crate) fn processing(&self) -> Option<Processing> {
        if self.filter.is_none()
            && self.effects.is_empty()
            && self.sends.iter().all(|send| send.filter.is_none())
        {
            return None;
        }
        Some(Processing {
            filter: self.filter.clone(),
            effects: self.effects.clone(),
            sends: self.sends.iter().map(|send| send.filter.clone()).collect(),
        })
    }

    pub(crate) fn commit_processing(&mut self, processing: Processing) {
        self.filter = processing.filter;
        self.effects = processing.effects;
        for (send, filter) in self.sends.iter_mut().zip(processing.sends) {
            send.filter = filter;
        }
    }

    /// Discards the memory of every filter and effect.
    pub(crate) fn reset_processing(&mut self) {
        let filters = self.filter.iter_mut().chain(
            self.sends
                .iter_mut()
                .filter_map(|send| send.filter.as_mut()),
        );
        for filter in filters {
            filter.reset();
        }
        for slot in &mut self.effects {
            slot.reset();
        }
    }

    /// Whether processing silence could still change an output or a level.
    pub(crate) fn has_tail(&self) -> bool {
        match &self.kind {
            VoiceKind::Source(source) if !source.started && !source.tails => return false,
            _ => {}
        }
        self.filter.as_ref().is_some_and(Filter::is_ringing)
            || self
                .sends
                .iter()
                .any(|send| send.filter.as_ref().is_some_and(Filter::is_ringing))
            || self.effects.iter().any(ChainSlot::is_ringing)
    }
}

/// The filters and effects of one voice.
pub(crate) struct Processing {
    pub filter: Option<Filter>,
    pub effects: Vec<ChainSlot>,
    /// One entry per send, in send order.
    pub sends: Vec<Option<Filter>>,
}

/// One output route, including its committed and requested matrix.
pub(crate) struct Send {
    pub destination: VoiceId,
    pub matrix: Vec<f32>,
    pub requested_matrix: Vec<f32>,
    /// The output filter, present when the send was created with one.
    pub filter: Option<Filter>,
}

/// A handle to a voice.
///
/// The handle is a slot number and a generation. Destroying a voice frees
/// its slot, and the next voice that takes the slot gets a new generation, so
/// a stale handle never names a live voice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VoiceId {
    slot: u32,
    generation: u32,
}

impl VoiceId {
    /// Builds the handle of the voice in a slot with a generation.
    pub(crate) fn new(slot: u32, generation: u32) -> Self {
        VoiceId { slot, generation }
    }

    /// The slot the voice lives in.
    pub(crate) fn slot(&self) -> u32 {
        self.slot
    }

    /// The generation the voice has in its slot.
    pub(crate) fn generation(&self) -> u32 {
        self.generation
    }
}

/// The three kinds of voice in the graph.
pub(crate) enum VoiceKind {
    /// The mastering voice of an engine.
    Mastering(MasteringState),
    /// A voice that receives and combines other voices.
    Submix(SubmixState),
    /// A source voice that plays buffers.
    Source(SourceState),
}

/// The state of a mastering voice.
pub(crate) struct MasteringState {
    /// The number of channels the engine mixes to.
    pub channels: u32,
    /// The sample rate the engine runs at.
    pub sample_rate: u32,
    /// The stream category the guest asked for.
    #[allow(dead_code)]
    pub stream_category: u32,
}

/// State of a submix voice, including its graph ordering.
pub(crate) struct SubmixState {
    pub channels: u32,
    pub sample_rate: u32,
    pub stage: u32,
}

/// The state of a source voice.
#[derive(Clone)]
pub(crate) struct SourceState {
    /// The wave format the voice plays.
    pub format: WaveFormat,
    /// The largest frequency ratio the voice accepts.
    pub max_frequency_ratio: f32,
    /// The current frequency ratio.
    pub frequency_ratio: f32,
    pub requested_frequency_ratio: f32,
    /// Whether the voice is playing.
    pub started: bool,
    /// Whether a stopped voice keeps processing its effects, as Stop with
    /// XAUDIO2_PLAY_TAILS asks.
    pub tails: bool,
    /// The number of samples the voice has played since the last stream end.
    pub samples_played: u64,
    /// Fractional progress retained by the synthetic engine clock.
    pub frame_remainder: u64,
    pub mix_phase: u64,
    pub mix_rate: u32,
    pub callbacks_enabled: bool,
    pub pending_advance: u32,
    /// Last input frame retained at a continuous buffer boundary for cubic SRC.
    pub previous_frame: Option<[f32; 6]>,
    /// The buffers the voice holds, the playing one first.
    pub queue: VecDeque<QueuedBuffer>,
    /// Submitted XMA2 packet fragments waiting for the complete logical extent.
    pub pending_xma: Vec<BufferDesc>,
}

impl SourceState {
    pub(crate) fn queued_buffer_count(&self) -> usize {
        self.pending_xma.len()
            + self
                .queue
                .iter()
                .map(|buffer| buffer.contexts().len())
                .sum::<usize>()
    }
}

/// One buffer waiting in the queue of a source voice.
#[derive(Clone)]
pub(crate) struct QueuedBuffer {
    /// The description the guest submitted.
    pub desc: BufferDesc,
    /// The frame after the last frame of the play region.
    pub play_end: u32,
    /// The first frame of the loop region.
    pub loop_begin: u32,
    /// The frame after the last frame of the loop region, when the buffer loops.
    pub loop_end: Option<u32>,
    /// The frame the voice plays next.
    pub cursor: u32,
    /// How many passes of the loop region the voice already made.
    pub loops_done: u32,
    /// Whether ExitLoop asked the voice not to loop this buffer again.
    pub exit_loop: bool,
    /// Whether the voice already reported the start of this buffer.
    pub notified_start: bool,
    /// Decoder and bounded cached samples, cloned with the staged render state.
    pub xma: RefCell<Option<Arc<XmaPlayback>>>,
    /// The original guest ranges in a fragmented extent, retained through
    /// playback and all loops. Empty for an ordinary single submission.
    pub fragments: Arc<[BufferDesc]>,
}

impl QueuedBuffer {
    pub(crate) fn contexts(&self) -> &[BufferDesc] {
        if self.fragments.is_empty() {
            std::slice::from_ref(&self.desc)
        } else {
            &self.fragments
        }
    }

    fn packet_address(&self, mut offset: usize, length: usize) -> Option<(u64, u64)> {
        for fragment in self.contexts() {
            let bytes = fragment.audio_bytes as usize;
            if offset < bytes {
                if offset.checked_add(length)? > bytes {
                    return None;
                }
                return Some((
                    fragment.audio_data.checked_add(offset as u64)?,
                    fragment.context,
                ));
            }
            offset -= bytes;
        }
        None
    }

    /// Distance to the next callback-visible loop or buffer boundary.
    pub(crate) fn frames_to_boundary(&self) -> u32 {
        let boundary = self
            .loop_end
            .filter(|&end| self.loops_remaining() && self.cursor < end)
            .unwrap_or(self.play_end);
        boundary - self.cursor
    }

    /// Whether the voice may make another pass of the loop region.
    pub fn loops_remaining(&self) -> bool {
        if self.loop_end.is_none() || self.exit_loop {
            return false;
        }
        self.desc.loop_count == XAUDIO2_LOOP_INFINITE || self.loops_done < self.desc.loop_count
    }
}

const XMA_FRAME_SAMPLES: u32 = 512;
// Large forward seeks and malformed extents must not create unlimited work
// in a single render. Normal sequential playback decodes one frame at a time.
const XMA_MAX_SEEK_FRAMES: u32 = 4096;

#[derive(Clone)]
struct XmaCursor {
    packets: XmaPacketReader,
    decoders: Vec<XmaDecoder>,
    next: u32,
    primed: bool,
}

/// A queued complete XMA2 extent has independent overlap and packet cursors.
/// Cache only a few adjacent decoded frames, plus the decoder checkpoint at a
/// loop's first frame. Render staging makes reads and decoder updates atomic.
#[derive(Clone)]
pub(crate) struct XmaPlayback {
    metadata: Xma2Format,
    format: WaveFormat,
    cursor: XmaCursor,
    loop_checkpoint: Option<XmaCursor>,
    cache: VecDeque<(u32, Vec<f32>)>,
}

impl XmaPlayback {
    pub(crate) fn new(format: WaveFormat, bytes: u32) -> Result<Self, Error> {
        let SampleFormat::Xma2(metadata) = format.format else {
            return Err(Error::InvalidCall(
                "an XMA2 decoder requires an XMA2 format",
            ));
        };
        Ok(Self {
            metadata,
            format,
            cursor: Self::start_cursor(format, metadata, bytes)?,
            loop_checkpoint: None,
            cache: VecDeque::new(),
        })
    }

    fn start_cursor(
        format: WaveFormat,
        metadata: Xma2Format,
        bytes: u32,
    ) -> Result<XmaCursor, Error> {
        let mut decoders = Vec::with_capacity(usize::from(metadata.streams));
        for stream in 0..metadata.streams {
            let channels = usize::from((format.channels - stream * 2).min(2));
            decoders.push(XmaDecoder::new(channels, format.sample_rate).map_err(xma_decode_error)?);
        }
        Ok(XmaCursor {
            packets: XmaPacketReader::new(bytes as usize, usize::from(metadata.streams))
                .map_err(xma_packet_error)?,
            decoders,
            next: 0,
            primed: false,
        })
    }

    fn decode_next<F>(
        &mut self,
        buffer: &QueuedBuffer,
        read: &mut F,
        fault_context: &mut u64,
    ) -> Result<Vec<f32>, Error>
    where
        F: FnMut(u64, &mut [u8]) -> Result<(), Error>,
    {
        // The initial transform frame produces priming output. Decode it to
        // establish overlap, then use subsequent frames and the final tail.
        if !self.cursor.primed {
            for (stream, decoder) in self.cursor.decoders.iter_mut().enumerate() {
                let frame = read_xma_frame(
                    &mut self.cursor.packets,
                    buffer,
                    stream,
                    read,
                    fault_context,
                )?
                .ok_or(Error::InvalidArg("XMA2 stream has no priming frame"))?;
                decoder.decode_frame(&frame).map_err(xma_decode_error)?;
                validate_voice_trim(decoder)?;
            }
            self.cursor.primed = true;
        }
        let frame_count = self.metadata.samples_encoded.div_ceil(XMA_FRAME_SAMPLES);
        let final_frame = self.cursor.next + 1 == frame_count;
        let channels = usize::from(self.format.channels);
        let mut output = vec![0.0; XMA_FRAME_SAMPLES as usize * channels];
        for (stream, decoder) in self.cursor.decoders.iter_mut().enumerate() {
            let frame = read_xma_frame(
                &mut self.cursor.packets,
                buffer,
                stream,
                read,
                fault_context,
            )?;
            let samples = match (frame, final_frame) {
                (Some(frame), false) => {
                    let samples = decoder.decode_frame(&frame).map_err(xma_decode_error)?;
                    validate_voice_trim(decoder)?;
                    Ok(samples)
                }
                (None, true) => decoder.finish(),
                _ => {
                    return Err(Error::InvalidArg(
                        "XMA2 stream length disagrees with declared samples",
                    ));
                }
            }
            .map_err(xma_decode_error)?;
            let channel_start = stream * 2;
            let stream_channels = (channels - channel_start).min(2);
            if samples.len() != XMA_FRAME_SAMPLES as usize * stream_channels
                || samples.iter().any(|sample| !sample.is_finite())
            {
                return Err(Error::InvalidArg("XMA2 decoder returned invalid samples"));
            }
            for (dst, src) in output
                .chunks_exact_mut(channels)
                .zip(samples.chunks_exact(stream_channels))
            {
                dst[channel_start..channel_start + stream_channels].copy_from_slice(src);
            }
        }
        self.cursor.next += 1;
        Ok(output)
    }

    pub(crate) fn frame<F>(
        &mut self,
        buffer: &QueuedBuffer,
        cursor: u32,
        output: &mut [f32],
        read: &mut F,
        fault_context: &mut u64,
    ) -> Result<(), Error>
    where
        F: FnMut(u64, &mut [u8]) -> Result<(), Error>,
    {
        if cursor >= self.metadata.samples_encoded {
            return Err(Error::InvalidArg("XMA2 cursor leaves declared samples"));
        }
        let target = cursor / XMA_FRAME_SAMPLES;
        if !self.cache.iter().any(|(index, _)| *index == target) {
            if target < self.cursor.next {
                self.cursor = match &self.loop_checkpoint {
                    Some(checkpoint) if checkpoint.next <= target => checkpoint.clone(),
                    _ => Self::start_cursor(self.format, self.metadata, buffer.desc.audio_bytes)?,
                };
            }
            if target - self.cursor.next >= XMA_MAX_SEEK_FRAMES {
                return Err(Error::NotImplemented(
                    "XMA2 seek exceeds the bounded decode span",
                ));
            }
            while self.cursor.next <= target {
                let index = self.cursor.next;
                if buffer.loop_end.is_some()
                    && index == buffer.loop_begin / XMA_FRAME_SAMPLES
                    && self.loop_checkpoint.is_none()
                {
                    self.loop_checkpoint = Some(self.cursor.clone());
                }
                let samples = self.decode_next(buffer, read, fault_context)?;
                self.cache.push_back((index, samples));
                if self.cache.len() > 3 {
                    self.cache.pop_front();
                }
            }
        }
        let (_, samples) = self
            .cache
            .iter()
            .find(|(index, _)| *index == target)
            .ok_or(Error::InvalidCall("XMA2 decoded frame cache is incomplete"))?;
        let start = (cursor % XMA_FRAME_SAMPLES) as usize * output.len();
        output.copy_from_slice(&samples[start..start + output.len()]);
        Ok(())
    }
}

// Attribute physical read failures to the submitted packet's context, and
// codec syntax failures to the fragment containing the frame's first bit.
fn read_xma_frame<F>(
    packets: &mut XmaPacketReader,
    buffer: &QueuedBuffer,
    stream: usize,
    read: &mut F,
    fault_context: &mut u64,
) -> Result<Option<crate::xma::XmaFrame>, Error>
where
    F: FnMut(u64, &mut [u8]) -> Result<(), Error>,
{
    let packet_context = |index: usize| {
        buffer
            .packet_address(
                index * crate::xma::XMA_PACKET_BYTES,
                crate::xma::XMA_PACKET_BYTES,
            )
            .map(|(_, context)| context)
    };
    let context = Cell::new(
        packets
            .current_packet_index(stream)
            .and_then(packet_context)
            .unwrap_or(buffer.desc.context),
    );
    let read_error = Cell::new(None);
    let result = packets.next_frame(stream, |offset, output| {
        let Some((address, physical_context)) = buffer.packet_address(offset, output.len()) else {
            return Err(XmaError::InvalidExtent("XMA2 packet address overflows"));
        };
        context.set(physical_context);
        read(address, output).map_err(|error| {
            read_error.set(Some(error));
            XmaError::InvalidExtent("the guest XMA2 packet is unreadable")
        })
    });
    *fault_context = match &result {
        Ok(Some(_)) => packets
            .frame_packet_index(stream)
            .and_then(packet_context)
            .unwrap_or(context.get()),
        _ => context.get(),
    };
    result.map_err(|error| read_error.get().unwrap_or_else(|| xma_packet_error(error)))
}

fn validate_voice_trim(decoder: &XmaDecoder) -> Result<(), Error> {
    if decoder.last_trim() != (0, 0) {
        return Err(Error::NotImplemented(
            "nonzero XMA2 codec trim requires a validated container timeline",
        ));
    }
    Ok(())
}

fn xma_packet_error(_error: XmaError) -> Error {
    Error::InvalidArg("malformed XMA2 packet stream")
}

fn xma_decode_error(error: XmaDecodeError) -> Error {
    match error {
        XmaDecodeError::Unsupported(reason) => Error::NotImplemented(reason),
        _ => Error::InvalidArg("malformed XMA2 codec frame"),
    }
}

/// Advances the sample clock of a source voice and reports what happened.
///
/// The clock only moves while the voice is playing. The voice jumps from one
/// boundary to the next instead of stepping frame by frame, so the cost is
/// proportional to the number of events, not the number of frames. The
/// boundary of the front buffer is the end of its loop region while loops
/// remain, and the end of its play region otherwise. Reaching a loop end
/// reports it and sends the cursor back to the start of the loop region;
/// reaching the play end reports a buffer end and drops the buffer, and a
/// buffer submitted with the end-of-stream flag then reports a stream end and
/// resets the sample count.
pub(crate) const MAX_PLAYBACK_EVENTS: usize = 65_536;

pub(crate) fn advance(state: &mut SourceState, frames: u32) -> Result<Vec<Event>, Error> {
    let mut staged = state.clone();
    let events = advance_bounded(&mut staged, frames, MAX_PLAYBACK_EVENTS)?;
    *state = staged;
    Ok(events)
}

/// Advance a staged source while respecting the caller's remaining event budget.
pub(crate) fn advance_bounded(
    state: &mut SourceState,
    frames: u32,
    budget: usize,
) -> Result<Vec<Event>, Error> {
    let mut events = Vec::new();
    let mut record = |event| {
        if events.len() == budget {
            Err(Error::OutOfMemory("the playback event budget is exhausted"))
        } else {
            events.push(event);
            Ok(())
        }
    };
    if !state.started {
        return Ok(events);
    }
    let mut remaining = frames;
    while remaining > 0 {
        let Some(buffer) = state.queue.front_mut() else {
            break;
        };
        let context = buffer.desc.context;
        if !buffer.notified_start {
            buffer.notified_start = true;
            for fragment in buffer.contexts() {
                record(Event::BufferStart {
                    context: fragment.context,
                })?;
            }
        }
        // The cursor never passes the loop end while loops remain, and a buffer
        // at its play end has already left the queue, so the step is positive.
        let loop_target = buffer
            .loop_end
            .filter(|&end| buffer.loops_remaining() && buffer.cursor < end);
        let boundary = loop_target.unwrap_or(buffer.play_end);
        let step = remaining.min(boundary - buffer.cursor);
        buffer.cursor += step;
        state.samples_played = state.samples_played.saturating_add(u64::from(step));
        remaining -= step;
        if buffer.cursor != boundary {
            break;
        }
        if loop_target.is_some() {
            buffer.loops_done = buffer.loops_done.saturating_add(1);
            buffer.cursor = buffer.loop_begin;
            record(Event::LoopEnd { context })?;
            continue;
        }
        let end_of_stream = buffer.desc.flags & XAUDIO2_END_OF_STREAM != 0;
        let finished = state.queue.pop_front().expect("live buffer");
        state.previous_frame = None;
        for fragment in finished.contexts() {
            record(Event::BufferEnd {
                context: fragment.context,
            })?;
        }
        if end_of_stream {
            record(Event::StreamEnd)?;
            state.samples_played = 0;
        }
    }
    if state.queue.is_empty() {
        state.frame_remainder = 0;
        state.previous_frame = None;
    }
    Ok(events)
}
