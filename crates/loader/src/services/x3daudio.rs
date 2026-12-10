// SPDX-License-Identifier: GPL-3.0-or-later

//! The guest-visible X3DAudio exports of x3daudio1_7.dll (#2948).
//!
//! The bounded spatial engine of `crates/xaudio2` owns the rules; this module
//! owns the boundary: it reads the public structures out of guest memory with
//! strict validation and writes the DSP settings back. X3DAudioCalculate
//! returns nothing, so invalid input is refused silently and counted rather
//! than reported; nothing is ever written half-way.

use crate::memory::GuestMemory;
use crate::services::ServicesState;
use xenora_xaudio2::hresult::{E_INVALIDARG, E_POINTER, S_OK};
use xenora_xaudio2::x3daudio::{
    Cone, CurvePoint, DspSettings, Emitter, HANDLE_BYTESIZE, Instance, Listener, Vector, calculate,
    calculate_flags as flag,
};

/// The counters of the calls the loader refused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Diagnostics {
    /// Calls with unreadable or unwritable guest memory.
    pub pointer: u64,
    /// Calls with structurally invalid input.
    pub invalid: u64,
}

/// The X3DAudio state of one guest process: counters only, the calculation
/// itself is stateless.
#[derive(Default)]
pub(crate) struct X3daudio {
    /// The counters of refused calls.
    pub diagnostics: Diagnostics,
}

// Structure sizes of the public x64 layout.
const LISTENER_SIZE: usize = 56;
const EMITTER_SIZE: usize = 128;
const DSP_SETTINGS_SIZE: usize = 56;
const CONE_SIZE: usize = 32;
const CURVE_SIZE: usize = 16;
const CURVE_POINT_SIZE: usize = 8;
/// The most curve points and emitter channels the engine accepts.
const MAX_POINTS: u64 = 64;

fn read_bytes(memory: &GuestMemory, address: u64, size: usize) -> Option<Vec<u8>> {
    if address == 0 {
        return None;
    }
    let mut bytes = vec![0u8; size];
    memory.read_bytes(address, &mut bytes).ok()?;
    Some(bytes)
}

fn f32_at(bytes: &[u8], at: usize) -> f32 {
    f32::from_le_bytes(bytes[at..at + 4].try_into().expect("in range"))
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("in range"))
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("in range"))
}

fn vector_at(bytes: &[u8], at: usize) -> Vector {
    Vector {
        x: f32_at(bytes, at),
        y: f32_at(bytes, at + 4),
        z: f32_at(bytes, at + 8),
    }
}

fn read_cone(memory: &GuestMemory, address: u64) -> Option<Option<Cone>> {
    if address == 0 {
        return Some(None);
    }
    let bytes = read_bytes(memory, address, CONE_SIZE)?;
    Some(Some(Cone {
        inner_angle: f32_at(&bytes, 0),
        outer_angle: f32_at(&bytes, 4),
        inner_volume: f32_at(&bytes, 8),
        outer_volume: f32_at(&bytes, 12),
        inner_lpf: f32_at(&bytes, 16),
        outer_lpf: f32_at(&bytes, 20),
        inner_reverb: f32_at(&bytes, 24),
        outer_reverb: f32_at(&bytes, 28),
    }))
}

fn read_curve(memory: &GuestMemory, address: u64) -> Option<Option<Vec<CurvePoint>>> {
    if address == 0 {
        return Some(None);
    }
    let header = read_bytes(memory, address, CURVE_SIZE)?;
    let points = u64_at(&header, 0);
    let count = u32_at(&header, 8) as u64;
    if points == 0 || count == 0 || count > MAX_POINTS {
        return None;
    }
    let mut bytes = vec![0u8; count as usize * CURVE_POINT_SIZE];
    memory.read_bytes(points, &mut bytes).ok()?;
    let mut curve = Vec::with_capacity(count as usize);
    for at in (0..bytes.len()).step_by(CURVE_POINT_SIZE) {
        curve.push(CurvePoint {
            distance: f32_at(&bytes, at),
            setting: f32_at(&bytes, at + 4),
        });
    }
    Some(Some(curve))
}

/// X3DAudioInitialize: validates the speaker mask and the speed of sound and
/// writes the deterministic twenty byte handle.
pub(crate) fn initialize(
    state: &ServicesState,
    memory: &mut GuestMemory,
    mask: u32,
    speed_of_sound: f32,
    out: u64,
) -> u64 {
    let mut x3d = state.x3daudio();
    if out == 0 {
        x3d.diagnostics.pointer += 1;
        return E_POINTER as u64;
    }
    let instance = match Instance::new(mask, speed_of_sound) {
        Ok(instance) => instance,
        Err(_) => {
            x3d.diagnostics.invalid += 1;
            return E_INVALIDARG as u64;
        }
    };
    if memory.write_bytes(out, &instance.encode()).is_err() {
        x3d.diagnostics.pointer += 1;
        return E_POINTER as u64;
    }
    S_OK as u64
}

/// X3DAudioCalculate: reads the listener, the emitter and the settings
/// skeleton, computes and writes the results back. Returns nothing: invalid
/// input leaves every output untouched and is counted.
pub(crate) fn calculate_guest(
    state: &ServicesState,
    memory: &mut GuestMemory,
    handle: u64,
    listener_address: u64,
    emitter_address: u64,
    flags: u32,
    dsp_address: u64,
) -> u64 {
    let mut x3d = state.x3daudio();
    if run(
        memory,
        handle,
        listener_address,
        emitter_address,
        flags,
        dsp_address,
    )
    .is_err()
    {
        x3d.diagnostics.invalid += 1;
    }
    0
}

fn run(
    memory: &mut GuestMemory,
    handle: u64,
    listener_address: u64,
    emitter_address: u64,
    flags: u32,
    dsp_address: u64,
) -> Result<(), ()> {
    let handle_bytes = read_bytes(memory, handle, HANDLE_BYTESIZE).ok_or(())?;
    let instance = Instance::decode(handle_bytes[..HANDLE_BYTESIZE].try_into().map_err(|_| ())?)
        .map_err(|_| ())?;

    let listener_bytes = read_bytes(memory, listener_address, LISTENER_SIZE).ok_or(())?;
    let listener = Listener {
        orient_front: vector_at(&listener_bytes, 0),
        orient_top: vector_at(&listener_bytes, 12),
        position: vector_at(&listener_bytes, 24),
        velocity: vector_at(&listener_bytes, 36),
        cone: read_cone(memory, u64_at(&listener_bytes, 48)).ok_or(())?,
    };

    let emitter_bytes = read_bytes(memory, emitter_address, EMITTER_SIZE).ok_or(())?;
    let channel_count = u32_at(&emitter_bytes, 64);
    let azimuths_address = u64_at(&emitter_bytes, 72);
    let channel_azimuths = if channel_count > 1 {
        if azimuths_address == 0 || channel_count as u64 > MAX_POINTS {
            return Err(());
        }
        let mut bytes = vec![0u8; channel_count as usize * 4];
        memory
            .read_bytes(azimuths_address, &mut bytes)
            .map_err(|_| ())?;
        Some(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes))
                .collect::<Vec<f32>>(),
        )
    } else {
        None
    };
    let emitter = Emitter {
        cone: read_cone(memory, u64_at(&emitter_bytes, 0)).ok_or(())?,
        orient_front: vector_at(&emitter_bytes, 8),
        orient_top: vector_at(&emitter_bytes, 20),
        position: vector_at(&emitter_bytes, 32),
        velocity: vector_at(&emitter_bytes, 44),
        inner_radius: f32_at(&emitter_bytes, 56),
        inner_radius_angle: f32_at(&emitter_bytes, 60),
        channel_count,
        channel_radius: f32_at(&emitter_bytes, 68),
        channel_azimuths,
        volume_curve: read_curve(memory, u64_at(&emitter_bytes, 80)).ok_or(())?,
        lfe_curve: read_curve(memory, u64_at(&emitter_bytes, 88)).ok_or(())?,
        lpf_direct_curve: read_curve(memory, u64_at(&emitter_bytes, 96)).ok_or(())?,
        lpf_reverb_curve: read_curve(memory, u64_at(&emitter_bytes, 104)).ok_or(())?,
        reverb_curve: read_curve(memory, u64_at(&emitter_bytes, 112)).ok_or(())?,
        curve_distance_scaler: f32_at(&emitter_bytes, 120),
        doppler_scaler: f32_at(&emitter_bytes, 124),
    };

    let dsp_bytes = read_bytes(memory, dsp_address, DSP_SETTINGS_SIZE).ok_or(())?;
    let matrix_address = u64_at(&dsp_bytes, 0);
    let delay_address = u64_at(&dsp_bytes, 8);
    let src_channels = u32_at(&dsp_bytes, 16);
    let dst_channels = u32_at(&dsp_bytes, 20);
    // Bounds before any allocation: 64 channels at either end.
    if src_channels == 0
        || src_channels as u64 > MAX_POINTS
        || dst_channels == 0
        || dst_channels as u64 > MAX_POINTS
    {
        return Err(());
    }
    let matrix_len = src_channels as usize * dst_channels as usize;
    let mut matrix = vec![0.0f32; matrix_len];
    let mut delays = vec![0.0f32; dst_channels as usize];
    let scalar_offsets;
    {
        let mut settings = DspSettings {
            matrix: Some(&mut matrix),
            delays: Some(&mut delays),
            src_channel_count: src_channels,
            dst_channel_count: dst_channels,
            lpf_direct_coefficient: 0.0,
            lpf_reverb_coefficient: 0.0,
            reverb_level: 0.0,
            doppler_factor: 1.0,
            emitter_to_listener_angle: 0.0,
            emitter_to_listener_distance: 0.0,
            emitter_velocity_component: 0.0,
            listener_velocity_component: 0.0,
        };
        calculate(&instance, &listener, &emitter, flags, &mut settings).map_err(|_| ())?;
        scalar_offsets = [
            settings.lpf_direct_coefficient,
            settings.lpf_reverb_coefficient,
            settings.reverb_level,
            settings.doppler_factor,
            settings.emitter_to_listener_angle,
            settings.emitter_to_listener_distance,
            settings.emitter_velocity_component,
            settings.listener_velocity_component,
        ];
    }

    // Everything validated: check every destination is writable before the
    // first write so nothing is ever written half-way.
    let write_matrix = flags & flag::MATRIX != 0 && matrix_address != 0;
    let write_delays = flags & flag::DELAY != 0 && delay_address != 0;
    if memory.check_write(dsp_address + 24, 32).is_err()
        || (write_matrix && memory.check_write(matrix_address, matrix_len * 4).is_err())
        || (write_delays
            && memory
                .check_write(delay_address, dst_channels as usize * 4)
                .is_err())
    {
        return Err(());
    }
    let mut scalars = Vec::with_capacity(32);
    for value in scalar_offsets {
        scalars.extend_from_slice(&value.to_le_bytes());
    }
    memory
        .write_bytes(dsp_address + 24, &scalars)
        .map_err(|_| ())?;
    if write_matrix {
        let bytes: Vec<u8> = matrix
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        memory.write_bytes(matrix_address, &bytes).map_err(|_| ())?;
    }
    if write_delays {
        let bytes: Vec<u8> = delays
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect();
        memory.write_bytes(delay_address, &bytes).map_err(|_| ())?;
    }
    Ok(())
}
