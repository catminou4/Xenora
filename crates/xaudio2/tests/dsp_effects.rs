// SPDX-License-Identifier: GPL-3.0-or-later

//! Parity of the XAPOFX effects with the independent Python oracle of
//! x3daudio_oracle.py, plus deterministic fuzzing. The echo taps and the
//! limiter steady state are closed-form analytic expectations; the
//! equalizer center gain is the documented linear amplitude ratio, derived
//! from the parameter documentation rather than the filter realization.

mod support;

use support::{Samples, engine, render, sine, source};
use xenora_xaudio2::{
    EchoParameters, EffectDescriptor, EffectId, EffectKind, EqParameters, LimiterParameters,
    Runtime, VoiceId,
};

const VECTORS: &str = include_str!("oracle_vectors.txt");

fn vector(name: &str) -> Vec<f64> {
    for line in VECTORS.lines() {
        if let Some(rest) = line.strip_prefix(name) {
            return rest
                .split_whitespace()
                .map(|value| value.parse().expect("oracle number"))
                .collect();
        }
    }
    panic!("missing oracle vector {name}");
}

fn on(effect: EffectId, output_channels: u32) -> EffectDescriptor {
    EffectDescriptor {
        effect,
        initial_state: true,
        output_channels,
    }
}

fn mono_source(
    rt: &mut Runtime,
    engine: xenora_xaudio2::EngineId,
    samples: &[f32],
) -> (Samples, VoiceId) {
    let mut memory = Samples::default();
    let voice = source(rt, engine, 0, &mut memory, samples, 0);
    (memory, voice)
}

#[test]
fn echo_impulse_taps_match_the_oracle() {
    let (mut rt, engine) = engine(1);
    // One frame of impulse then silence; one millisecond of delay.
    let mut samples = vec![0.0f32; 480];
    samples[0] = 1.0;
    let (memory, voice) = mono_source(&mut rt, engine, &samples);
    let echo = rt.create_effect(EffectKind::FxEcho).unwrap();
    rt.set_effect_chain(voice, Some(&[on(echo, 1)])).unwrap();
    rt.release_effect(echo).unwrap();
    rt.set_echo_parameters(
        voice,
        0,
        &EchoParameters {
            wet_dry_mix: 0.5,
            feedback: 0.5,
            delay: 1.0,
        },
        0,
    )
    .unwrap();
    rt.start(voice, 0, 0).unwrap();
    let output = render(&mut rt, engine, &memory, 480);
    let taps = vector("echo_taps ");
    // One millisecond at 48 kHz: the echo taps land every 48 frames.
    for (tap, expected) in taps.iter().enumerate() {
        let frame = tap * 48;
        assert!(
            (output[frame] - expected).abs() < 1e-5,
            "echo tap {tap} at frame {frame}: {} versus oracle {expected}",
            output[frame]
        );
    }
    // Between the taps the line is silent.
    for (frame, value) in output.iter().enumerate() {
        if frame % 48 != 0 && frame < 48 * 6 {
            assert!(
                value.abs() < 1e-7,
                "frame {frame} should be silent: {value}"
            );
        }
    }
}

#[test]
fn equalizer_center_gain_is_the_documented_linear_ratio() {
    let (mut rt, engine) = engine(1);
    // Sixty samples per period at 800 hertz; long enough for the sections
    // to settle, measured over the final whole periods.
    let samples = sine(800.0, 0.1, 480 * 10);
    let (memory, voice) = mono_source(&mut rt, engine, &samples);
    let eq = rt.create_effect(EffectKind::FxEq).unwrap();
    rt.set_effect_chain(voice, Some(&[on(eq, 1)])).unwrap();
    rt.release_effect(eq).unwrap();
    let mut parameters = EqParameters::default();
    parameters.bands[0] = [800.0, 4.0, 1.0];
    rt.set_eq_parameters(voice, 0, &parameters, 0).unwrap();
    rt.start(voice, 0, 0).unwrap();
    let output = render(&mut rt, engine, &memory, 480 * 10);
    let settled = &output[output.len() - 120..];
    let peak = settled.iter().copied().fold(0.0f64, f64::max);
    let documented = vector("eq_documented_center ")[0];
    // The documented behavior: amplitude at the center frequency is the
    // linear gain ratio, here four times the input amplitude of 0.1.
    assert!(
        (peak - 0.1 * documented).abs() < 0.02,
        "center peak {peak} versus documented {}",
        0.1 * documented
    );
    let realization = vector("eq_center_gain ")[0];
    assert!(
        (peak - 0.1 * realization).abs() < 0.02,
        "center peak {peak} versus oracle realization {}",
        0.1 * realization
    );
}

#[test]
fn equalizer_unity_gain_is_transparent_and_out_of_range_is_refused() {
    let (mut rt, engine) = engine(1);
    let samples = sine(800.0, 0.4, 480);
    let (memory, voice) = mono_source(&mut rt, engine, &samples);
    let eq = rt.create_effect(EffectKind::FxEq).unwrap();
    rt.set_effect_chain(voice, Some(&[on(eq, 1)])).unwrap();
    rt.release_effect(eq).unwrap();
    // The defaults are unity gain everywhere: the output is the input.
    rt.set_eq_parameters(voice, 0, &EqParameters::default(), 0)
        .unwrap();
    rt.start(voice, 0, 0).unwrap();
    let output = render(&mut rt, engine, &memory, 480);
    let tail = &output[output.len() - 60..];
    let input_tail = &samples[480 - 60..];
    for (index, (actual, expected)) in tail.iter().zip(input_tail).enumerate() {
        assert!(
            (actual - f64::from(*expected)).abs() < 1e-3,
            "unity gain frame {index}: {actual} versus {expected}"
        );
    }
    // Out-of-range parameters are refused without touching the chain.
    let mut invalid = EqParameters::default();
    invalid.bands[0][1] = 100.0;
    assert!(rt.set_eq_parameters(voice, 0, &invalid, 0).is_err());
    invalid = EqParameters::default();
    invalid.bands[2][0] = 5.0;
    assert!(rt.set_eq_parameters(voice, 0, &invalid, 0).is_err());
}

#[test]
fn limiter_bounds_hot_input_at_the_oracle_steady_state() {
    let (mut rt, engine) = engine(1);
    // A sine at 1.8 times full scale through loudness five hundred.
    let samples = sine(500.0, 1.8, 480 * 4);
    let (memory, voice) = mono_source(&mut rt, engine, &samples);
    let limiter = rt.create_effect(EffectKind::FxMasteringLimiter).unwrap();
    rt.set_effect_chain(voice, Some(&[on(limiter, 1)])).unwrap();
    rt.release_effect(limiter).unwrap();
    rt.set_limiter_parameters(
        voice,
        0,
        &LimiterParameters {
            release: 6,
            loudness: 500,
        },
        0,
    )
    .unwrap();
    rt.start(voice, 0, 0).unwrap();
    let output = render(&mut rt, engine, &memory, 480 * 4);
    // Nothing ever leaves the unit range.
    assert!(
        output.iter().all(|sample| sample.abs() <= 1.0),
        "the limiter must bound every sample"
    );
    // The settled peak sits at the oracle steady state with the release
    // ripple of the gain recovery.
    let steady = vector("limiter_steady_peak ")[0];
    let settled = &output[output.len() - 192..];
    let peak = settled.iter().copied().fold(0.0f64, f64::max);
    assert!(
        (peak - steady).abs() < 0.06,
        "settled peak {peak} versus oracle steady state {steady}"
    );
    // Out-of-range parameters are refused.
    assert!(
        rt.set_limiter_parameters(
            voice,
            0,
            &LimiterParameters {
                release: 0,
                loudness: 500
            },
            0
        )
        .is_err()
    );
    assert!(
        rt.set_limiter_parameters(
            voice,
            0,
            &LimiterParameters {
                release: 6,
                loudness: 0
            },
            0
        )
        .is_err()
    );
}

#[test]
fn echo_out_of_range_delay_is_refused() {
    let (mut rt, engine) = engine(1);
    let samples = sine(500.0, 0.4, 480);
    let (_memory, voice) = mono_source(&mut rt, engine, &samples);
    let echo = rt.create_effect(EffectKind::FxEcho).unwrap();
    rt.set_effect_chain(voice, Some(&[on(echo, 1)])).unwrap();
    rt.release_effect(echo).unwrap();
    for delay in [0.0, 0.5, 2_001.0, f32::NAN] {
        assert!(
            rt.set_echo_parameters(
                voice,
                0,
                &EchoParameters {
                    wet_dry_mix: 0.5,
                    feedback: 0.5,
                    delay,
                },
                0,
            )
            .is_err(),
            "delay {delay} must be refused"
        );
    }
}

#[test]
fn deterministic_parameter_fuzzing_never_propagates_nan() {
    let (mut rt, engine) = engine(1);
    // The input loops forever so the chain keeps rendering across rounds.
    let samples = sine(750.0, 1.2, 480);
    let mut memory = Samples::default();
    let voice = source(&mut rt, engine, 0, &mut memory, &samples, 255);
    let eq = rt.create_effect(EffectKind::FxEq).unwrap();
    let echo = rt.create_effect(EffectKind::FxEcho).unwrap();
    let limiter = rt.create_effect(EffectKind::FxMasteringLimiter).unwrap();
    rt.set_effect_chain(voice, Some(&[on(eq, 1), on(echo, 1), on(limiter, 1)]))
        .unwrap();
    rt.release_effect(eq).unwrap();
    rt.release_effect(echo).unwrap();
    rt.release_effect(limiter).unwrap();
    rt.start(voice, 0, 0).unwrap();
    // A deterministic LCG walks the documented parameter corners.
    let mut state = 0x243f6a88u32;
    let mut next = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state
    };
    for round in 0..24u32 {
        let mut bands = [[1.0f32; 3]; 4];
        for band in &mut bands {
            band[0] = 20.0 + (next() % 19_980) as f32;
            band[1] = 0.126 + (next() % 781) as f32 / 100.0;
            band[2] = 0.1 + (next() % 19) as f32 / 10.0;
        }
        rt.set_eq_parameters(voice, 0, &EqParameters { bands }, 0)
            .unwrap();
        rt.set_echo_parameters(
            voice,
            1,
            &EchoParameters {
                wet_dry_mix: (next() % 101) as f32 / 100.0,
                feedback: (next() % 101) as f32 / 100.0,
                delay: 1.0 + (next() % 1_999) as f32,
            },
            0,
        )
        .unwrap();
        rt.set_limiter_parameters(
            voice,
            2,
            &LimiterParameters {
                release: 1 + next() % 20,
                loudness: 1 + next() % 1_800,
            },
            0,
        )
        .unwrap();
        let output = render(&mut rt, engine, &memory, 480);
        assert!(
            output.iter().all(|sample| sample.is_finite()),
            "round {round} produced non-finite output"
        );
        assert!(
            output.iter().all(|sample| sample.abs() <= 1.0),
            "round {round} left the unit range past the limiter"
        );
    }
}
