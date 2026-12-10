// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::{Arc, Mutex};

use crate::effect::EffectState;
use crate::{
    Effect, Error, Listener, MAX_BUFFER_BYTES, MAX_NOTIFICATIONS, MIX_RATE, PcmEncoding, PcmFormat,
    Spatial, decode_frame,
};

pub const STOP_NOTIFICATION: usize = usize::MAX;
const PHASE_SCALE: u64 = 1_000_000;
const PHASE_DENOMINATOR: u64 = MIX_RATE as u64 * PHASE_SCALE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Notification {
    pub offset: usize,
    pub event: u64,
}

#[derive(Debug, Clone)]
pub struct LockRegions {
    pub offset: usize,
    pub first: Vec<u8>,
    pub second: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(crate) struct Ring {
    bytes: Vec<u8>,
    active: Option<(usize, usize, usize)>,
}
impl Ring {
    pub(crate) fn new(format: PcmFormat, size: usize) -> Result<Self, Error> {
        format.validate()?;
        if size == 0 || size > MAX_BUFFER_BYTES || !size.is_multiple_of(format.block_align()) {
            return Err(Error::InvalidArgument);
        }
        Ok(Self {
            bytes: vec![
                if format.encoding == PcmEncoding::U8 {
                    128
                } else {
                    0
                };
                size
            ],
            active: None,
        })
    }
    pub(crate) fn len(&self) -> usize {
        self.bytes.len()
    }
    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
    pub(crate) fn lock(&mut self, offset: usize, len: usize) -> Result<LockRegions, Error> {
        if self.active.is_some() {
            return Err(Error::Busy);
        }
        if offset >= self.len() || len == 0 || len > self.len() {
            return Err(Error::InvalidArgument);
        }
        let first = len.min(self.len() - offset);
        let second = len - first;
        self.active = Some((offset, first, second));
        Ok(LockRegions {
            offset,
            first: self.bytes[offset..offset + first].to_vec(),
            second: self.bytes[..second].to_vec(),
        })
    }
    pub(crate) fn unlock(&mut self, lock: LockRegions, write: bool) -> Result<(), Error> {
        let region = (lock.offset, lock.first.len(), lock.second.len());
        if self.active != Some(region) {
            return Err(Error::InvalidCall);
        }
        if write {
            self.bytes[lock.offset..lock.offset + lock.first.len()].copy_from_slice(&lock.first);
            self.bytes[..lock.second.len()].copy_from_slice(&lock.second);
        }
        self.active = None;
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Notifications {
    positions: Vec<Notification>,
    pending: Vec<u64>,
}
impl Notifications {
    pub(crate) fn set(
        &mut self,
        mut positions: Vec<Notification>,
        size: usize,
    ) -> Result<(), Error> {
        if positions.len() > MAX_NOTIFICATIONS {
            return Err(Error::Limit);
        }
        if positions
            .iter()
            .any(|p| p.event == 0 || (p.offset != STOP_NOTIFICATION && p.offset >= size))
        {
            return Err(Error::InvalidArgument);
        }
        positions.sort_by_key(|n| n.offset);
        self.positions = positions;
        self.pending.clear();
        Ok(())
    }
    fn signal_range(&mut self, range: impl std::ops::RangeBounds<usize>) {
        for notification in &self.positions {
            if range.contains(&notification.offset) && !self.pending.contains(&notification.event) {
                self.pending.push(notification.event);
            }
        }
    }
    pub(crate) fn at(&mut self, offset: usize) {
        self.signal_range(offset..=offset);
    }
    pub(crate) fn cross(&mut self, old: usize, advance: usize, size: usize, looping: bool) {
        if advance == 0 {
            return;
        }
        // Notify when the cursor reaches a position, including an exact
        // endpoint. Position zero is reached again only by a looping cursor.
        let end = old + advance;
        self.signal_range(old + 1..=end.min(size - 1));
        if looping && end >= size {
            self.signal_range(0..=(end - size).min(size - 1));
        }
    }
    pub(crate) fn stop(&mut self) {
        for notification in &self.positions {
            if notification.offset == STOP_NOTIFICATION
                && !self.pending.contains(&notification.event)
            {
                self.pending.push(notification.event);
            }
        }
    }
    pub(crate) fn drain(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.pending)
    }
}

/// A playback voice with independent controls and shared duplicate PCM bytes.
pub struct Buffer {
    format: PcmFormat,
    ring: Arc<Mutex<Ring>>,
    owns_lock: bool,
    frequency: u32,
    volume: i32,
    pan: i32,
    // Source frame position with a fixed denominator. This retains fractional progress
    // independently of the caller's choice of mix-call boundaries.
    phase: u64,
    playing: bool,
    looping: bool,
    notifications: Notifications,
    spatial: Option<Spatial>,
    pending_spatial: Option<Spatial>,
    effects: Vec<EffectState>,
}
impl Buffer {
    pub fn new(format: PcmFormat, bytes: usize) -> Result<Self, Error> {
        Ok(Self {
            format,
            ring: Arc::new(Mutex::new(Ring::new(format, bytes)?)),
            owns_lock: false,
            frequency: format.sample_rate,
            volume: 0,
            pan: 0,
            phase: 0,
            playing: false,
            looping: false,
            notifications: Notifications::default(),
            spatial: None,
            pending_spatial: None,
            effects: Vec::new(),
        })
    }
    pub fn duplicate(&self) -> Self {
        Self {
            format: self.format,
            ring: self.ring.clone(),
            owns_lock: false,
            frequency: self.frequency,
            volume: self.volume,
            pan: self.pan,
            phase: 0,
            playing: false,
            looping: false,
            notifications: Notifications::default(),
            spatial: self.spatial,
            pending_spatial: None,
            effects: self
                .effects
                .iter()
                .map(|state| EffectState::new(state.parameters))
                .collect(),
        }
    }
    pub fn format(&self) -> PcmFormat {
        self.format
    }
    pub fn len(&self) -> usize {
        self.ring.lock().unwrap().len()
    }
    pub fn is_empty(&self) -> bool {
        false
    }
    pub fn lock(&mut self, offset: usize, len: usize) -> Result<LockRegions, Error> {
        let regions = self.ring.lock().unwrap().lock(offset, len)?;
        self.owns_lock = true;
        Ok(regions)
    }
    pub fn unlock(&mut self, lock: LockRegions) -> Result<(), Error> {
        if !self.owns_lock {
            return Err(Error::InvalidCall);
        }

        let mut ring = self.ring.lock().unwrap();
        if ring.active != Some((lock.offset, lock.first.len(), lock.second.len())) {
            return Err(Error::InvalidCall);
        }
        if self.format.encoding == PcmEncoding::F32 {
            // A byte lock may bisect a sample. Check every affected frame
            // against the prospective bytes before committing any writes.
            let mut proposed = ring.bytes.clone();
            proposed[lock.offset..lock.offset + lock.first.len()].copy_from_slice(&lock.first);
            proposed[..lock.second.len()].copy_from_slice(&lock.second);
            if proposed
                .as_chunks::<4>()
                .0
                .iter()
                .any(|sample| !f32::from_le_bytes(*sample).is_finite())
            {
                return Err(Error::InvalidArgument);
            }
        }
        ring.unlock(lock, true)?;
        self.owns_lock = false;
        Ok(())
    }
    pub fn play(&mut self, looping: bool) {
        if !self.playing {
            self.notifications.at(self.cursors().0);
        }
        self.playing = true;
        self.looping = looping;
    }
    pub fn stop(&mut self) {
        if self.playing {
            self.notifications.stop();
        }
        self.playing = false;
    }
    pub fn is_playing(&self) -> bool {
        self.playing
    }
    pub fn is_looping(&self) -> bool {
        self.playing && self.looping
    }
    pub fn set_position(&mut self, byte: usize) -> Result<(), Error> {
        if byte >= self.len() || !byte.is_multiple_of(self.format.block_align()) {
            return Err(Error::InvalidArgument);
        }
        self.phase = ((byte / self.format.block_align()) as u64) * PHASE_DENOMINATOR;
        Ok(())
    }
    pub fn cursors(&self) -> (usize, usize) {
        let cursor = ((self.phase / PHASE_DENOMINATOR) as usize) * self.format.block_align();
        let write_lead = if self.playing {
            (self.frequency as usize / 100) * self.format.block_align()
        } else {
            0
        };
        (cursor, (cursor + write_lead) % self.len())
    }
    pub fn set_frequency(&mut self, frequency: u32) -> Result<(), Error> {
        let frequency = if frequency == 0 {
            self.format.sample_rate
        } else {
            frequency
        };
        if !(100..=200_000).contains(&frequency) {
            return Err(Error::InvalidArgument);
        }
        self.frequency = frequency;
        Ok(())
    }
    pub fn frequency(&self) -> u32 {
        self.frequency
    }
    pub fn set_volume(&mut self, value: i32) -> Result<(), Error> {
        if !(-10_000..=0).contains(&value) {
            return Err(Error::InvalidArgument);
        }
        self.volume = value;
        Ok(())
    }
    pub fn volume(&self) -> i32 {
        self.volume
    }
    pub fn set_pan(&mut self, value: i32) -> Result<(), Error> {
        if !(-10_000..=10_000).contains(&value) {
            return Err(Error::InvalidArgument);
        }
        self.pan = value;
        Ok(())
    }
    pub fn pan(&self) -> i32 {
        self.pan
    }
    pub fn set_notifications(&mut self, positions: Vec<Notification>) -> Result<(), Error> {
        if self.playing {
            return Err(Error::InvalidCall);
        }
        self.notifications.set(positions, self.len())
    }
    pub fn drain_notifications(&mut self) -> Vec<u64> {
        self.notifications.drain()
    }
    pub fn set_spatial(&mut self, spatial: Spatial, deferred: bool) -> Result<(), Error> {
        spatial.validate()?;
        if self.format.channels != 1 {
            return Err(Error::Unsupported);
        }
        if deferred {
            self.pending_spatial = Some(spatial);
        } else {
            self.spatial = Some(spatial);
            self.pending_spatial = None;
        }
        Ok(())
    }
    pub fn spatial(&self) -> Option<Spatial> {
        self.spatial
    }
    pub fn pending_spatial(&self) -> Option<Spatial> {
        self.pending_spatial.or(self.spatial)
    }
    pub fn commit_deferred(&mut self) {
        if let Some(spatial) = self.pending_spatial.take() {
            self.spatial = Some(spatial);
        }
    }
    pub fn effects(&self) -> Vec<Effect> {
        self.effects.iter().map(|state| state.parameters).collect()
    }
    pub fn set_effects(&mut self, effects: Vec<Effect>) -> Result<(), Error> {
        if self.playing || self.ring.lock().unwrap().active.is_some() {
            return Err(Error::InvalidCall);
        }
        if effects.len() > 8 {
            return Err(Error::Limit);
        }
        for effect in &effects {
            effect.validate()?;
        }
        self.effects = effects.into_iter().map(EffectState::new).collect();
        Ok(())
    }
    pub fn set_effect(&mut self, index: usize, effect: Effect) -> Result<(), Error> {
        effect.validate()?;
        let state = self.effects.get_mut(index).ok_or(Error::InvalidArgument)?;
        if std::mem::discriminant(&state.parameters) != std::mem::discriminant(&effect) {
            return Err(Error::InvalidArgument);
        }
        *state = EffectState::new(effect);
        Ok(())
    }
    /// Advance the stream clock without rendering missed output. Effect
    /// histories are cleared at this discontinuity; PCM and controls persist.
    pub fn skip(&mut self, frames: u64, listener: &Listener) -> Result<(), Error> {
        listener.validate()?;
        if !self.playing || frames == 0 {
            return Ok(());
        }
        let doppler = self.spatial.map_or(1.0, |s| s.gains(*listener).1);
        let step = self.source_step(doppler);
        let size = self.len();
        self.advance_phase(u128::from(step) * u128::from(frames), size);
        for effect in &mut self.effects {
            *effect = EffectState::new(effect.parameters);
        }
        Ok(())
    }

    fn source_step(&self, doppler: f64) -> u64 {
        (f64::from(self.frequency) * doppler * PHASE_SCALE as f64).round() as u64
    }

    fn advance_phase(&mut self, advance: u128, size: usize) {
        let align = self.format.block_align();
        let limit = (size / align) as u128 * u128::from(PHASE_DENOMINATOR);
        let end = u128::from(self.phase) + advance;
        let old = u128::from(self.phase / PHASE_DENOMINATOR);
        let crossed = if self.looping { end } else { end.min(limit) };
        // Notifications coalesce by event, so at most one full traversal
        // after the starting cursor is enough to signal every crossed offset.
        let advance_bytes = ((crossed / u128::from(PHASE_DENOMINATOR) - old) * align as u128)
            .min(size as u128) as usize;
        self.notifications
            .cross(old as usize * align, advance_bytes, size, self.looping);
        self.phase = (end % limit) as u64;
        if !self.looping && end >= limit {
            self.phase = 0;
            self.stop();
        }
    }

    /// Add the voice to an interleaved 48 kHz stereo mix. The caller clips
    /// after all voices have been added.
    pub fn mix(&mut self, output: &mut [f32], listener: &Listener) -> Result<(), Error> {
        if !output.len().is_multiple_of(2) || output.len() > MAX_BUFFER_BYTES {
            return Err(Error::InvalidArgument);
        }
        listener.validate()?;
        if !self.playing {
            return Ok(());
        }
        let (spatial, doppler) = self.spatial.map_or(([1.0; 2], 1.0), |s| s.gains(*listener));
        let volume = attenuation(self.volume);
        let left = volume * spatial[0] * attenuation(-self.pan.max(0));
        let right = volume * spatial[1] * attenuation(self.pan.min(0));
        let step = self.source_step(doppler);
        let align = self.format.block_align();
        let shared = Arc::clone(&self.ring);
        let ring = shared.lock().unwrap();
        let size = ring.len();
        let frames = size / align;
        for dst in output.as_chunks_mut::<2>().0 {
            let old = (self.phase / PHASE_DENOMINATOR) as usize;
            let next = if old + 1 == frames {
                if self.looping { 0 } else { old }
            } else {
                old + 1
            };
            let fraction = (self.phase % PHASE_DENOMINATOR) as f64 / PHASE_DENOMINATOR as f64;
            let mut sample = {
                let a = decode_frame(self.format, &ring.bytes[old * align..(old + 1) * align])?;
                let b = decode_frame(self.format, &ring.bytes[next * align..(next + 1) * align])?;
                std::array::from_fn(|i| {
                    (f64::from(a[i]) * (1.0 - fraction) + f64::from(b[i]) * fraction) as f32
                })
            };
            for effect in &mut self.effects {
                sample = effect.process(sample);
            }
            dst[0] += sample[0] * left;
            dst[1] += sample[1] * right;
            self.advance_phase(u128::from(step), size);
            if !self.playing {
                break;
            }
        }
        Ok(())
    }
}
fn attenuation(hundredth_db: i32) -> f32 {
    if hundredth_db == -10_000 {
        0.0
    } else {
        10_f32.powf(hundredth_db as f32 / 2000.0)
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        if self.owns_lock {
            self.ring.lock().unwrap().active = None;
        }
    }
}
