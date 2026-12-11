// SPDX-License-Identifier: GPL-3.0-or-later

//! Cooperative, headless 48 kHz DirectSound and waveform audio clock.
//! Audio and guest callbacks advance only on the guest scheduler. The
//! existing XAudio2/WASAPI device uses its own processing-pass contract.

use super::{ServicesState, threads::ThreadRequest};
use crate::cpu::ExitReason;
use crate::imports::{CallbackStart, ImportRegistry, ServiceStatus};
use crate::memory::{GuestMemory, MemoryError};
use std::sync::Arc;

const PERIOD_TICKS: u64 = 100_000;
const PERIOD_FRAMES: usize = 480;
const CAPTURE_SAMPLES: usize = 48_000 * 2 * 10;
const CALLBACK_MODULE: &str = "xenora_winmm.dll";
const CALLBACK_WORKER: &str = "WaveCallbackPump";

#[derive(Default)]
pub(super) struct LegacyAudio {
    next_due: Option<u64>,
    worker: Option<u32>,
    trampoline: u64,
    capture: Vec<f32>,
    dropped_frames: u64,
    missed_periods: u64,
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let owned = Arc::clone(state);
    registry.register_callback_task(
        CALLBACK_MODULE,
        CALLBACK_WORKER,
        ServiceStatus::Partial,
        move |_, teb, memory, scratch| {
            let id = owned.thread_id_of(teb);
            if owned.legacy_audio.lock().expect("legacy audio").worker != Some(id) {
                return Err(ExitReason::ServiceAbiViolation);
            }
            Ok(owned
                .take_wave_callback(memory, scratch)?
                .unwrap_or(CallbackStart::Return(0)))
        },
    );
    let index = registry
        .service_index(CALLBACK_MODULE, CALLBACK_WORKER)
        .expect("wave callback worker");
    state.legacy_audio.lock().expect("legacy audio").trampoline =
        registry.dynamic_trampolines().expose(index);
}

impl ServicesState {
    /// Take the retained headless DirectSound and waveform-output mix.
    /// Interleaved stereo frames use the synthetic 48 kHz clock. The capture
    /// retains at most ten seconds until drained by the host observer.
    pub fn take_legacy_audio_samples(&self) -> Vec<f32> {
        std::mem::take(&mut self.legacy_audio.lock().expect("legacy audio").capture)
    }

    /// Return numbers of capture frames lost to the retention bound and
    /// audio periods missed when the host clock jumps beyond the deadline.
    pub fn legacy_audio_losses(&self) -> (u64, u64) {
        let audio = self.legacy_audio.lock().expect("legacy audio");
        (audio.dropped_frames, audio.missed_periods)
    }

    fn wave_worker_available(&self) -> bool {
        let mut audio = self.legacy_audio.lock().expect("legacy audio");
        if audio
            .worker
            .is_some_and(|id| self.worker_object(id).is_some())
        {
            return false;
        }
        audio.worker = None;
        audio.trampoline != 0
    }

    fn legacy_render_deadline(&self) -> Option<u64> {
        let active = self.has_started_dsound() || self.has_started_wave();
        let now = self.clock.performance_count();
        let mut audio = self.legacy_audio.lock().expect("legacy audio");
        if !active {
            audio.next_due = None;
            return None;
        }
        Some(
            *audio
                .next_due
                .get_or_insert(now.saturating_add(PERIOD_TICKS)),
        )
    }

    pub(crate) fn legacy_audio_deadline(&self) -> Option<u64> {
        self.legacy_render_deadline()
            .into_iter()
            .chain(
                (self.wave_worker_available() && self.has_pending_wave_callback())
                    .then(|| self.clock.performance_count()),
            )
            .min()
    }

    pub(crate) fn schedule_legacy_audio(&self, memory: &mut GuestMemory) -> Result<(), ExitReason> {
        let now = self.clock.performance_count();
        if let Some(deadline) = self.legacy_render_deadline().filter(|&due| due <= now) {
            let missed = now.saturating_sub(deadline) / PERIOD_TICKS;
            {
                let mut audio = self.legacy_audio.lock().expect("legacy audio");
                audio.next_due = Some(
                    deadline.saturating_add(PERIOD_TICKS.saturating_mul(missed.saturating_add(1))),
                );
                audio.missed_periods = audio.missed_periods.saturating_add(missed);
            }
            if missed != 0 {
                self.skip_dsound_periods(missed, deadline);
                self.skip_wave_periods(memory, missed, deadline)?;
            }
            let period_end = deadline.saturating_add(PERIOD_TICKS.saturating_mul(missed));
            let mut mix = self.drain_dsound_pcm(PERIOD_FRAMES, period_end);
            let wave = self.drain_wave_pcm(memory, PERIOD_FRAMES, period_end)?;
            if wave.len() != PERIOD_FRAMES * 2 || mix.len() != wave.len() {
                return Err(ExitReason::ServiceAbiViolation);
            }
            for (sample, added) in mix.iter_mut().zip(wave) {
                *sample += added;
                if !sample.is_finite() {
                    return Err(ExitReason::ServiceAbiViolation);
                }
                *sample = sample.clamp(-1.0, 1.0);
            }
            self.complete_dsound_period(&mix, period_end);
            let mut audio = self.legacy_audio.lock().expect("legacy audio");
            let retain = (CAPTURE_SAMPLES - audio.capture.len()).min(mix.len());
            audio.capture.extend_from_slice(&mix[..retain]);
            audio.dropped_frames = audio
                .dropped_frames
                .saturating_add(((mix.len() - retain) / 2) as u64);
        }
        if self.has_pending_wave_callback() && self.wave_worker_available() {
            let trampoline = self.legacy_audio.lock().expect("legacy audio").trampoline;
            let request = ThreadRequest {
                stack: 0,
                start: trampoline,
                parameter: 0,
                suspended: false,
                reservation: false,
                id_output: 0,
            };
            let handle = self.create_thread(0, memory, &request)?;
            if handle == 0 {
                return Err(ExitReason::MemoryFault(MemoryError::AllocationFailed));
            }
            let (object, _) = self
                .thread_handle(0, handle)
                .map_err(|_| ExitReason::ServiceAbiViolation)?;
            let id = match *object.lock().expect("wave callback thread") {
                super::events::Waitable::Thread { id, .. } => id,
                _ => return Err(ExitReason::ServiceAbiViolation),
            };
            if !self.close_thread_waitable(handle) {
                return Err(ExitReason::ServiceAbiViolation);
            }
            self.legacy_audio.lock().expect("legacy audio").worker = Some(id);
        }
        Ok(())
    }
}
