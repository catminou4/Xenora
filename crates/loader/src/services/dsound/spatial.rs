// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use xenora_dsound::Spatial;

pub(super) const LISTENER_METHODS: &[&str] = &[
    "GetAllParameters",
    "GetDistanceFactor",
    "GetDopplerFactor",
    "GetOrientation",
    "GetPosition",
    "GetRolloffFactor",
    "GetVelocity",
    "SetAllParameters",
    "SetDistanceFactor",
    "SetDopplerFactor",
    "SetOrientation",
    "SetPosition",
    "SetRolloffFactor",
    "SetVelocity",
    "CommitDeferredSettings",
];
pub(super) const BUFFER_METHODS: &[&str] = &[
    "GetAllParameters",
    "GetConeAngles",
    "GetConeOrientation",
    "GetConeOutsideVolume",
    "GetMaxDistance",
    "GetMinDistance",
    "GetMode",
    "GetPosition",
    "GetVelocity",
    "SetAllParameters",
    "SetConeAngles",
    "SetConeOrientation",
    "SetConeOutsideVolume",
    "SetMaxDistance",
    "SetMinDistance",
    "SetMode",
    "SetPosition",
    "SetVelocity",
];
fn f(memory: &GuestMemory, address: u64) -> HResult<f32> {
    Ok(f32::from_bits(word(memory, address)?))
}
fn pf(memory: &mut GuestMemory, address: u64, value: f32) -> HResult<()> {
    put32(memory, address, value.to_bits())
}
fn get_vec(memory: &GuestMemory, address: u64) -> HResult<[f32; 3]> {
    let mut b = [0; 12];
    memory.read_bytes(address, &mut b).map_err(|_| POINTER)?;
    Ok(std::array::from_fn(|i| {
        f32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap())
    }))
}
fn put_vec(memory: &mut GuestMemory, address: u64, value: [f32; 3]) -> HResult<()> {
    let b: Vec<u8> = value.into_iter().flat_map(f32::to_le_bytes).collect();
    write(memory, address, &b)
}
fn arg_f(call: &Call<'_>, i: usize) -> HResult<f32> {
    Ok(f32::from_bits(call.f32(i).map_err(|_| POINTER)?.0))
}
fn vec_arg(call: &Call<'_>, start: usize) -> HResult<[f32; 3]> {
    Ok([
        arg_f(call, start)?,
        arg_f(call, start + 1)?,
        arg_f(call, start + 2)?,
    ])
}
fn deferred(call: &Call<'_>, idx: usize) -> HResult<bool> {
    match call.u32(idx).map_err(|_| POINTER)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(INVALID),
    }
}
fn read_listener(memory: &GuestMemory, p: u64) -> HResult<Listener> {
    if word(memory, p)? != 64 {
        return Err(INVALID);
    }
    let mut b = [0; 64];
    memory.read_bytes(p, &mut b).map_err(|_| POINTER)?;
    Ok(Listener {
        position: get_vec(memory, p + 4)?,
        velocity: get_vec(memory, p + 16)?,
        front: get_vec(memory, p + 28)?,
        top: get_vec(memory, p + 40)?,
        distance_factor: f(memory, p + 52)?,
        rolloff_factor: f(memory, p + 56)?,
        doppler_factor: f(memory, p + 60)?,
    })
}
fn write_listener(memory: &mut GuestMemory, p: u64, v: Listener) -> HResult<()> {
    if word(memory, p)? != 64 {
        return Err(INVALID);
    }
    let values = v
        .position
        .into_iter()
        .chain(v.velocity)
        .chain(v.front)
        .chain(v.top)
        .chain([v.distance_factor, v.rolloff_factor, v.doppler_factor]);
    let mut bytes = 64u32.to_le_bytes().to_vec();
    bytes.extend(values.flat_map(f32::to_le_bytes));
    write(memory, p, &bytes)
}
fn read_spatial(memory: &GuestMemory, p: u64) -> HResult<Spatial> {
    if word(memory, p)? != 64 {
        return Err(INVALID);
    }
    let mut b = [0; 64];
    memory.read_bytes(p, &mut b).map_err(|_| POINTER)?;
    Ok(Spatial {
        position: get_vec(memory, p + 4)?,
        velocity: get_vec(memory, p + 16)?,
        inside_cone_angle: word(memory, p + 28)?,
        outside_cone_angle: word(memory, p + 32)?,
        cone_orientation: get_vec(memory, p + 36)?,
        cone_outside_volume: word(memory, p + 48)? as i32,
        min_distance: f(memory, p + 52)?,
        max_distance: f(memory, p + 56)?,
        mode: word(memory, p + 60)?,
    })
}
fn write_spatial(memory: &mut GuestMemory, p: u64, v: Spatial) -> HResult<()> {
    if word(memory, p)? != 64 {
        return Err(INVALID);
    }
    let mut bytes = 64u32.to_le_bytes().to_vec();
    bytes.extend(
        v.position
            .into_iter()
            .chain(v.velocity)
            .flat_map(f32::to_le_bytes),
    );
    bytes.extend(v.inside_cone_angle.to_le_bytes());
    bytes.extend(v.outside_cone_angle.to_le_bytes());
    bytes.extend(v.cone_orientation.into_iter().flat_map(f32::to_le_bytes));
    bytes.extend(v.cone_outside_volume.to_le_bytes());
    bytes.extend(v.min_distance.to_le_bytes());
    bytes.extend(v.max_distance.to_le_bytes());
    bytes.extend(v.mode.to_le_bytes());
    write(memory, p, &bytes)
}
pub(super) fn method(
    ds: &mut DirectSound,
    memory: &mut GuestMemory,
    cpu: &CpuState,
    a: &Win64Args,
    root: u64,
    kind: Kind,
    slot: usize,
) -> HResult<()> {
    if kind == Kind::Listener {
        let parent = ds.objects[&root].parent.ok_or(INVALID)?;
        let (Data::Device(d) | Data::Duplex(d)) = &mut ds.objects.get_mut(&parent).unwrap().data
        else {
            return Err(INVALID);
        };
        let current = d.listener;
        match slot {
            3 => write_listener(memory, a.rdx, current),
            4 => pf(memory, a.rdx, current.distance_factor),
            5 => pf(memory, a.rdx, current.doppler_factor),
            6 => {
                put_vec(memory, a.rdx, current.front)?;
                put_vec(memory, a.r8, current.top)
            }
            7 => put_vec(memory, a.rdx, current.position),
            8 => pf(memory, a.rdx, current.rolloff_factor),
            9 => put_vec(memory, a.rdx, current.velocity),
            17 => {
                if let Some(pending) = d.deferred_listener.take() {
                    d.listener = pending;
                }
                for obj in ds
                    .objects
                    .values_mut()
                    .filter(|obj| obj.parent == Some(parent))
                {
                    if let Data::Voice(v) = &mut obj.data {
                        v.buffer.commit_deferred();
                    }
                }
                Ok(())
            }
            _ => {
                let call = Call::new(a, cpu, memory);
                let deferred = deferred(
                    &call,
                    match slot {
                        13 => 7,
                        14 | 16 => 4,
                        10 | 11 | 12 | 15 => 2,
                        _ => return Err(UNSUPPORTED),
                    },
                )?;
                let mut change = if deferred {
                    d.deferred_listener.unwrap_or(current)
                } else {
                    current
                };
                let update = |change: &mut Listener| -> HResult<()> {
                    match slot {
                        10 => *change = read_listener(memory, a.rdx)?,
                        11 => change.distance_factor = arg_f(&call, 1)?,
                        12 => change.doppler_factor = arg_f(&call, 1)?,
                        13 => {
                            change.front = vec_arg(&call, 1)?;
                            change.top = vec_arg(&call, 4)?;
                        }
                        14 => change.position = vec_arg(&call, 1)?,
                        15 => change.rolloff_factor = arg_f(&call, 1)?,
                        16 => change.velocity = vec_arg(&call, 1)?,
                        _ => return Err(UNSUPPORTED),
                    }
                    *change = change.orthonormalized().map_err(error)?;
                    Ok(())
                };
                update(&mut change)?;
                if deferred {
                    d.deferred_listener = Some(change);
                } else {
                    if slot == 10 {
                        d.deferred_listener = None;
                    } else if let Some(mut pending) = d.deferred_listener {
                        update(&mut pending)?;
                        d.deferred_listener = Some(pending);
                    }
                    d.listener = change;
                }
                Ok(())
            }
        }
    } else {
        let Data::Voice(v) = &mut ds.objects.get_mut(&root).unwrap().data else {
            return Err(INVALID);
        };
        let b = &mut v.buffer;
        let current = b.spatial().ok_or(INVALID)?;
        match slot {
            3 => write_spatial(memory, a.rdx, current),
            4 => {
                put32(memory, a.rdx, current.inside_cone_angle)?;
                put32(memory, a.r8, current.outside_cone_angle)
            }
            5 => put_vec(memory, a.rdx, current.cone_orientation),
            6 => put32(memory, a.rdx, current.cone_outside_volume as u32),
            7 => pf(memory, a.rdx, current.max_distance),
            8 => pf(memory, a.rdx, current.min_distance),
            9 => put32(memory, a.rdx, current.mode),
            10 => put_vec(memory, a.rdx, current.position),
            11 => put_vec(memory, a.rdx, current.velocity),
            _ => {
                let call = Call::new(a, cpu, memory);
                let deferred = deferred(
                    &call,
                    match slot {
                        12 | 15 | 16 | 17 | 18 => 2,
                        13 => 3,
                        14 | 19 | 20 => 4,
                        _ => return Err(UNSUPPORTED),
                    },
                )?;
                let mut change = if deferred {
                    b.pending_spatial().unwrap_or(current)
                } else {
                    current
                };
                let update = |change: &mut Spatial| -> HResult<()> {
                    match slot {
                        12 => *change = read_spatial(memory, a.rdx)?,
                        13 => {
                            change.inside_cone_angle = a.rdx as u32;
                            change.outside_cone_angle = a.r8 as u32;
                        }
                        14 => change.cone_orientation = vec_arg(&call, 1)?,
                        15 => change.cone_outside_volume = a.rdx as i32,
                        16 => change.max_distance = arg_f(&call, 1)?,
                        17 => change.min_distance = arg_f(&call, 1)?,
                        18 => change.mode = a.rdx as u32,
                        19 => change.position = vec_arg(&call, 1)?,
                        20 => change.velocity = vec_arg(&call, 1)?,
                        _ => return Err(UNSUPPORTED),
                    }
                    change.validate().map_err(error)
                };
                update(&mut change)?;
                let pending = if !deferred && slot != 12 {
                    if let Some(mut pending) =
                        b.pending_spatial().filter(|pending| *pending != current)
                    {
                        update(&mut pending)?;
                        Some(pending)
                    } else {
                        None
                    }
                } else {
                    None
                };
                b.set_spatial(change, deferred).map_err(error)?;
                if let Some(pending) = pending {
                    b.set_spatial(pending, true).map_err(error)?;
                }
                Ok(())
            }
        }
    }
}
