// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use xenora_dsound::Effect;

fn class(kind: Kind) -> [u8; 16] {
    match kind {
        Kind::Echo => guid(
            0xef3e932c,
            0xd40b,
            0x4f51,
            [0x8c, 0xcf, 0x3f, 0x98, 0xf1, 0xb2, 0x9d, 0x5d],
        ),
        Kind::Chorus => guid(
            0xefe6629c,
            0x81f7,
            0x4281,
            [0xbd, 0x91, 0xc9, 0xd6, 0x04, 0xa9, 0x5a, 0xf6],
        ),
        Kind::Flanger => guid(
            0xefca3d92,
            0xdfd8,
            0x4672,
            [0xa6, 0x03, 0x74, 0x20, 0x89, 0x4b, 0xad, 0x98],
        ),
        Kind::ParamEq => guid(
            0x120ced89,
            0x3bf4,
            0x4173,
            [0xa1, 0x32, 0x3c, 0xb4, 0x06, 0xcf, 0x32, 0x31],
        ),
        Kind::Compressor => guid(
            0xef011f79,
            0x4000,
            0x406d,
            [0x87, 0xaf, 0xbf, 0xfb, 0x3f, 0xc3, 0x9d, 0x57],
        ),
        Kind::Gargle => guid(
            0xdafd8210,
            0x5711,
            0x4b91,
            [0x9f, 0xe3, 0xf7, 0x5b, 0x7a, 0xe2, 0x79, 0xbf],
        ),
        Kind::Reverb => guid(
            0x87fc0268,
            0x9a55,
            0x4360,
            [0x95, 0xaa, 0, 0x4a, 0x1d, 0x9d, 0xe2, 0x6c],
        ),
        _ => unreachable!(),
    }
}
pub(super) fn iid(kind: Kind) -> [u8; 16] {
    match kind {
        Kind::Echo => guid(
            0x8bd28edf,
            0x50db,
            0x4e92,
            [0xa2, 0xbd, 0x44, 0x54, 0x88, 0xd1, 0xed, 0x42],
        ),
        Kind::Chorus => guid(
            0x880842e3,
            0x145f,
            0x43e6,
            [0xa9, 0x34, 0xa7, 0x18, 0x06, 0xe5, 0x05, 0x47],
        ),
        Kind::Flanger => guid(
            0x903e9878,
            0x2c92,
            0x4072,
            [0x9b, 0x2c, 0xea, 0x68, 0xf5, 0x39, 0x67, 0x83],
        ),
        Kind::ParamEq => guid(
            0xc03ca9fe,
            0xfe90,
            0x4204,
            [0x80, 0x78, 0x82, 0x33, 0x4c, 0xd1, 0x77, 0xda],
        ),
        Kind::Compressor => guid(
            0x4bbd1154,
            0x62f6,
            0x4e2c,
            [0xa1, 0x5c, 0xd3, 0xb6, 0xc4, 0x17, 0xf7, 0xa0],
        ),
        Kind::Gargle => guid(
            0xd616f352,
            0xd622,
            0x11ce,
            [0xaa, 0xc5, 0, 0x20, 0xaf, 0x0b, 0x99, 0xa3],
        ),
        Kind::Reverb => guid(
            0x46858c3a,
            0x0dc6,
            0x45e3,
            [0xb7, 0x60, 0xd4, 0xee, 0xf1, 0x6c, 0xb3, 0x25],
        ),
        _ => unreachable!(),
    }
}
pub(super) fn name(kind: Kind) -> &'static str {
    match kind {
        Kind::Echo => "IDirectSoundFXEcho",
        Kind::Chorus => "IDirectSoundFXChorus",
        Kind::Flanger => "IDirectSoundFXFlanger",
        Kind::ParamEq => "IDirectSoundFXParamEq",
        Kind::Compressor => "IDirectSoundFXCompressor",
        Kind::Gargle => "IDirectSoundFXGargle",
        Kind::Reverb => "IDirectSoundFXWavesReverb",
        _ => unreachable!(),
    }
}
const EFFECT_KINDS: [Kind; 7] = [
    Kind::Echo,
    Kind::Chorus,
    Kind::Flanger,
    Kind::ParamEq,
    Kind::Compressor,
    Kind::Gargle,
    Kind::Reverb,
];
fn kind_of(effect: Effect) -> Option<Kind> {
    Some(match effect {
        Effect::Echo { .. } => Kind::Echo,
        Effect::Chorus { .. } => Kind::Chorus,
        Effect::Flanger { .. } => Kind::Flanger,
        Effect::ParamEq { .. } => Kind::ParamEq,
        Effect::Compressor { .. } => Kind::Compressor,
        Effect::Gargle { .. } => Kind::Gargle,
        Effect::WavesReverb { .. } => Kind::Reverb,
        _ => return None,
    })
}
fn default_effect(kind: Kind) -> Effect {
    match kind {
        Kind::Echo => Effect::Echo {
            wet_dry_mix: 50.0,
            feedback: 50.0,
            left_delay: 500.0,
            right_delay: 500.0,
            pan_delay: false,
        },
        Kind::Chorus => Effect::Chorus {
            wet_dry_mix: 50.0,
            depth: 10.0,
            feedback: 25.0,
            frequency: 1.1,
            waveform: 1,
            delay: 16.0,
            phase: 3,
        },
        Kind::Flanger => Effect::Flanger {
            wet_dry_mix: 50.0,
            depth: 100.0,
            feedback: -50.0,
            frequency: 0.25,
            waveform: 1,
            delay: 2.0,
            phase: 2,
        },
        Kind::ParamEq => Effect::ParamEq {
            center: 8000.0,
            bandwidth: 12.0,
            gain: 0.0,
        },
        Kind::Compressor => Effect::Compressor {
            gain: 0.0,
            attack: 10.0,
            release: 200.0,
            threshold: -20.0,
            ratio: 3.0,
            predelay: 4.0,
        },
        Kind::Gargle => Effect::Gargle {
            rate_hz: 20,
            wave_shape: 0,
        },
        Kind::Reverb => Effect::WavesReverb {
            in_gain: 0.0,
            reverb_mix: 0.0,
            reverb_time: 1000.0,
            high_freq_rt_ratio: 0.001,
        },
        _ => unreachable!(),
    }
}
fn word_count(kind: Kind) -> usize {
    match kind {
        Kind::Echo => 5,
        Kind::Chorus | Kind::Flanger => 7,
        Kind::ParamEq => 3,
        Kind::Compressor => 6,
        Kind::Gargle => 2,
        Kind::Reverb => 4,
        _ => unreachable!(),
    }
}
fn read_parameters(memory: &GuestMemory, address: u64, kind: Kind) -> HResult<Effect> {
    let count = word_count(kind);
    let mut bytes = [0; 28];
    memory
        .read_bytes(address, &mut bytes[..count * 4])
        .map_err(|_| POINTER)?;
    let w = |i: usize| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap());
    let f = |i| f32::from_bits(w(i));
    Ok(match kind {
        Kind::Echo => {
            if w(4) > 1 {
                return Err(INVALID);
            }
            Effect::Echo {
                wet_dry_mix: f(0),
                feedback: f(1),
                left_delay: f(2),
                right_delay: f(3),
                pan_delay: w(4) != 0,
            }
        }
        Kind::Chorus => Effect::Chorus {
            wet_dry_mix: f(0),
            depth: f(1),
            feedback: f(2),
            frequency: f(3),
            waveform: w(4),
            delay: f(5),
            phase: w(6) as i32,
        },
        Kind::Flanger => Effect::Flanger {
            wet_dry_mix: f(0),
            depth: f(1),
            feedback: f(2),
            frequency: f(3),
            waveform: w(4),
            delay: f(5),
            phase: w(6) as i32,
        },
        Kind::ParamEq => Effect::ParamEq {
            center: f(0),
            bandwidth: f(1),
            gain: f(2),
        },
        Kind::Compressor => Effect::Compressor {
            gain: f(0),
            attack: f(1),
            release: f(2),
            threshold: f(3),
            ratio: f(4),
            predelay: f(5),
        },
        Kind::Gargle => Effect::Gargle {
            rate_hz: w(0),
            wave_shape: w(1),
        },
        Kind::Reverb => Effect::WavesReverb {
            in_gain: f(0),
            reverb_mix: f(1),
            reverb_time: f(2),
            high_freq_rt_ratio: f(3),
        },
        _ => unreachable!(),
    })
}
fn write_parameters(memory: &mut GuestMemory, address: u64, effect: Effect) -> HResult<()> {
    let values = match effect {
        Effect::Echo {
            wet_dry_mix,
            feedback,
            left_delay,
            right_delay,
            pan_delay,
        } => vec![
            wet_dry_mix.to_bits(),
            feedback.to_bits(),
            left_delay.to_bits(),
            right_delay.to_bits(),
            u32::from(pan_delay),
        ],
        Effect::Chorus {
            wet_dry_mix,
            depth,
            feedback,
            frequency,
            waveform,
            delay,
            phase,
        }
        | Effect::Flanger {
            wet_dry_mix,
            depth,
            feedback,
            frequency,
            waveform,
            delay,
            phase,
        } => vec![
            wet_dry_mix.to_bits(),
            depth.to_bits(),
            feedback.to_bits(),
            frequency.to_bits(),
            waveform,
            delay.to_bits(),
            phase as u32,
        ],
        Effect::ParamEq {
            center,
            bandwidth,
            gain,
        } => vec![center.to_bits(), bandwidth.to_bits(), gain.to_bits()],
        Effect::Compressor {
            gain,
            attack,
            release,
            threshold,
            ratio,
            predelay,
        } => vec![
            gain.to_bits(),
            attack.to_bits(),
            release.to_bits(),
            threshold.to_bits(),
            ratio.to_bits(),
            predelay.to_bits(),
        ],
        Effect::Gargle {
            rate_hz,
            wave_shape,
        } => vec![rate_hz, wave_shape],
        Effect::WavesReverb {
            in_gain,
            reverb_mix,
            reverb_time,
            high_freq_rt_ratio,
        } => vec![
            in_gain.to_bits(),
            reverb_mix.to_bits(),
            reverb_time.to_bits(),
            high_freq_rt_ratio.to_bits(),
        ],
        _ => return Err(UNSUPPORTED),
    };
    write(
        memory,
        address,
        &values
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}
pub(super) fn set_fx(memory: &mut GuestMemory, a: &Win64Args, b: &mut Buffer) -> HResult<()> {
    if b.is_playing() {
        return Err(INVALID_CALL);
    }
    let count = a.rdx as u32 as usize;
    if count > 8 {
        return Err(INVALID);
    }
    if count != 0
        && (b.len() as u64) * 1000
            < u64::from(b.format().sample_rate) * b.format().block_align() as u64 * 150
    {
        return Err(0x887800b4);
    }

    if count == 0 && (a.r8 != 0 || a.r9 != 0) {
        return Err(INVALID);
    }
    if count != 0 {
        memory.check_write(a.r9, count * 4).map_err(|_| POINTER)?;
    }
    let mut effects = Vec::with_capacity(count);
    for index in 0..count {
        let p = a.r8.checked_add(index as u64 * 40).ok_or(POINTER)?;
        let mut desc = [0; 40];
        memory.read_bytes(p, &mut desc).map_err(|_| POINTER)?;
        if word(memory, p)? != 40
            || word(memory, p + 4)? & !2 != 0
            || memory.read_u64(p + 24).map_err(|_| POINTER)? != 0
            || memory.read_u64(p + 32).map_err(|_| POINTER)? != 0
        {
            return Err(INVALID);
        }
        let class_id = read_guid(memory, p + 8)?;
        let kind = EFFECT_KINDS
            .into_iter()
            .find(|k| class(*k) == class_id)
            .ok_or(0x887800dc_u32)?;
        effects.push(default_effect(kind));
    }
    b.set_effects(effects).map_err(error)?;
    for i in 0..count {
        put32(memory, a.r9 + i as u64 * 4, 2)?;
    }
    Ok(())
}
pub(super) fn get_object(
    ds: &mut DirectSound,
    memory: &mut GuestMemory,
    a: &Win64Args,
    root: u64,
) -> HResult<()> {
    let out = a.get(4, memory).map_err(|_| POINTER)?;
    put64(memory, out, 0)?;
    let class_id = read_guid(memory, a.rdx)?;
    let requested = read_guid(memory, a.r9)?;
    let all = guid(
        0xaa114de5,
        0xc262,
        0x4169,
        [0xa1, 0xc8, 0x23, 0xd6, 0x98, 0xcc, 0x73, 0xb5],
    );
    let Data::Voice(v) = &ds.objects[&root].data else {
        return Err(INVALID);
    };
    let (index, kind) = v
        .buffer
        .effects()
        .into_iter()
        .enumerate()
        .filter_map(|(i, e)| kind_of(e).map(|k| (i, k)))
        .filter(|(_, k)| class_id == all || class(*k) == class_id)
        .nth(a.r8 as u32 as usize)
        .ok_or(0x88781161_u32)?;
    if requested != kind.iid() && requested != UNKNOWN {
        return Err(NO_INTERFACE);
    }
    if let Some((&address, _)) = ds.objects.iter().find(|(p, o)| {
        o.parent == Some(root)
            && matches!(o.data,Data::Effect(i) if i==index)
            && ds.interfaces[p].kind == kind
    }) {
        put64(memory, out, address)?;
        ds.add_ref(address);
        return Ok(());
    }
    ds.create(memory, kind, Data::Effect(index), Some(root), out)?;
    Ok(())
}
pub(super) fn method(
    ds: &mut DirectSound,
    memory: &mut GuestMemory,
    a: &Win64Args,
    root: u64,
    kind: Kind,
    slot: usize,
) -> HResult<()> {
    let effect = &ds.objects[&root];
    let Data::Effect(index) = effect.data else {
        return Err(INVALID);
    };
    let parent = effect.parent.ok_or(INVALID)?;
    let Data::Voice(v) = &mut ds.objects.get_mut(&parent).unwrap().data else {
        return Err(INVALID);
    };
    let current = *v.buffer.effects().get(index).ok_or(INVALID_CALL)?;
    if kind_of(current) != Some(kind) {
        return Err(INVALID_CALL);
    }
    match slot {
        3 => v
            .buffer
            .set_effect(index, read_parameters(memory, a.rdx, kind)?)
            .map_err(error),
        4 => write_parameters(memory, a.rdx, current),
        _ => Err(UNSUPPORTED),
    }
}
