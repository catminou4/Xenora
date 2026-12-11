// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_dsound::{
    Buffer, Capture, Effect, Error, Listener, Notification, PcmEncoding, PcmFormat,
    STOP_NOTIFICATION, Spatial, decode_frame, encode_frame,
};

fn format(rate: u32) -> PcmFormat {
    PcmFormat::new(1, rate, PcmEncoding::I16).unwrap()
}

fn voice(rate: u32, samples: &[i16]) -> Buffer {
    let mut voice = Buffer::new(format(rate), samples.len() * 2).unwrap();
    let mut lock = voice.lock(0, samples.len() * 2).unwrap();
    for (chunk, sample) in lock.first.as_chunks_mut::<2>().0.iter_mut().zip(samples) {
        *chunk = sample.to_le_bytes();
    }
    voice.unlock(lock).unwrap();
    voice
}

fn near(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() < 0.00001,
        "{actual} != {expected}"
    );
}

#[test]
fn pcm_byte_oracles() {
    for (encoding, bytes) in [
        (PcmEncoding::U8, vec![0, 192]),
        (PcmEncoding::I16, vec![0, 128, 0, 64]),
        (PcmEncoding::I24, vec![0, 0, 128, 0, 0, 64]),
        (PcmEncoding::I32, vec![0, 0, 0, 128, 0, 0, 0, 64]),
        (PcmEncoding::F32, vec![0, 0, 128, 191, 0, 0, 0, 63]),
    ] {
        let format = PcmFormat::new(2, 48_000, encoding).unwrap();
        assert_eq!(decode_frame(format, &bytes).unwrap(), [-1.0, 0.5]);
        let mut encoded = vec![0; bytes.len()];
        encode_frame(format, [-1.0, 0.5], &mut encoded).unwrap();
        assert_eq!(encoded, bytes);
    }
}

#[test]
fn wrap_dup_controls_and_lock_lifetime() {
    let mut original = voice(48_000, &[0, 0, 0, 0]);
    let mut duplicate = original.duplicate();
    let mut lock = original.lock(6, 4).unwrap();
    lock.first.copy_from_slice(&16_384i16.to_le_bytes());
    lock.second.copy_from_slice(&(-16_384i16).to_le_bytes());
    assert_eq!(duplicate.lock(0, 2).unwrap_err(), Error::Busy);
    assert_eq!(duplicate.unlock(lock.clone()), Err(Error::InvalidCall));
    original.unlock(lock).unwrap();
    original.set_pan(10_000).unwrap();
    original.set_volume(-2000).unwrap();
    assert_eq!(duplicate.pan(), 0);
    assert_eq!(duplicate.volume(), 0);
    duplicate.play(false);
    let mut output = [0.0; 8];
    duplicate.mix(&mut output, &Listener::default()).unwrap();
    assert_eq!(output, [-0.5, -0.5, 0., 0., 0., 0., 0.5, 0.5]);
    assert!(!duplicate.is_playing());
    assert!(!original.is_playing());
    original.lock(0, 2).unwrap();
    drop(original);
    let lock = duplicate.lock(0, 2).unwrap();
    duplicate.unlock(lock).unwrap();
}

#[test]
fn fractional_interpolation_and_exact_clock() {
    let mut buffer = voice(24_000, &[0, 16_384, 0, -16_384]);
    buffer.play(true);
    let mut output = [0.; 16];
    buffer.mix(&mut output, &Listener::default()).unwrap();
    let stereo: Vec<f32> = [0., 0.25, 0.5, 0.25, 0., -0.25, -0.5, -0.25]
        .into_iter()
        .flat_map(|x| [x, x])
        .collect();
    assert_eq!(output.as_slice(), stereo);
    assert_eq!(buffer.cursors().0, 0);

    let mut buffer = voice(44_100, &[0; 44101]);
    buffer.play(true);
    for _ in 0..100 {
        buffer.mix(&mut [0.; 960], &Listener::default()).unwrap();
    }
    assert_eq!(buffer.cursors().0, 88200);
}

#[test]
fn gain_and_notification_crossings() {
    let mut buffer = voice(48_000, &[16_384; 4]);
    buffer.set_frequency(144_000).unwrap();
    buffer.set_pan(2000).unwrap();
    buffer.set_volume(-2000).unwrap();
    buffer
        .set_notifications(vec![
            Notification {
                offset: 4,
                event: 2,
            },
            Notification {
                offset: 0,
                event: 1,
            },
            Notification {
                offset: STOP_NOTIFICATION,
                event: 3,
            },
        ])
        .unwrap();
    buffer.play(true);
    let mut frame = [0.; 2];
    buffer.mix(&mut frame, &Listener::default()).unwrap();
    near(frame[0], 0.005);
    near(frame[1], 0.05);
    assert_eq!(buffer.drain_notifications(), [1, 2]);
    buffer.mix(&mut [0.; 2], &Listener::default()).unwrap();
    // Three source frames from byte 6 wrap through byte 0 to byte 4.
    assert_eq!(buffer.drain_notifications(), [1, 2]);
    buffer.stop();
    assert_eq!(buffer.drain_notifications(), [3]);
    buffer.stop();
    assert!(buffer.drain_notifications().is_empty());
}

#[test]
fn deferred_3d_and_distance() {
    let mut buffer = voice(48_000, &[16_384; 8]);
    buffer.set_spatial(Spatial::default(), false).unwrap();
    let spatial = Spatial {
        position: [2., 0., 0.],
        ..Spatial::default()
    };
    buffer.set_spatial(spatial, true).unwrap();
    buffer.play(true);
    let mut frame = [0.; 2];
    buffer.mix(&mut frame, &Listener::default()).unwrap();
    assert_eq!(frame, [0.5, 0.5]);
    assert_eq!(buffer.spatial(), Some(Spatial::default()));
    buffer.commit_deferred();
    let mut frame = [0.; 2];
    buffer.mix(&mut frame, &Listener::default()).unwrap();
    assert_eq!(frame, [0., 0.25]);
}

#[test]
fn echo_impulse_and_validation() {
    let mut samples = [0; 150];
    samples[0] = 16_384;
    let mut buffer = voice(48_000, &samples);
    let effect = Effect::Echo {
        wet_dry_mix: 100.,
        feedback: 50.,
        left_delay: 1.,
        right_delay: 2.,
        pan_delay: false,
    };
    buffer.set_effects(vec![effect]).unwrap();
    assert_eq!(
        buffer.set_effect(
            0,
            Effect::Gargle {
                rate_hz: 10,
                wave_shape: 0
            }
        ),
        Err(Error::InvalidArgument)
    );
    buffer.play(false);
    let mut output = [0.; 300];
    buffer.mix(&mut output, &Listener::default()).unwrap();
    near(output[96], 0.5);
    near(output[192], 0.25);
    near(output[193], 0.5);
    near(output[0], 0.);
    near(output[95], 0.);
    assert_eq!(buffer.effects(), [effect]);
}

#[test]
fn capture_wrap_and_fractional_rate() {
    let mut capture = Capture::new(format(24_000), 8).unwrap();
    capture
        .set_notifications(vec![
            Notification {
                offset: 2,
                event: 1,
            },
            Notification {
                offset: STOP_NOTIFICATION,
                event: 2,
            },
        ])
        .unwrap();
    capture.start(true);
    capture
        .feed(&[
            [0., 0.],
            [0.25, 0.25],
            [0., 0.],
            [0.5, 0.5],
            [0., 0.],
            [-0.5, -0.5],
            [0., 0.],
            [-0.25, -0.25],
            [0., 0.],
            [0.75, 0.75],
        ])
        .unwrap();
    assert_eq!(capture.cursors(), (2, 2));
    assert_eq!(capture.drain_notifications(), [1]);
    capture.stop();
    assert_eq!(capture.drain_notifications(), [2]);
    let lock = capture.lock(6, 4).unwrap();
    assert_eq!(lock.first, (-8192i16).to_le_bytes());
    assert_eq!(lock.second, 24576i16.to_le_bytes());
    capture.unlock(lock).unwrap();
}

#[test]
fn malformed_float_write_is_atomic() {
    let fmt = PcmFormat::new(1, 48_000, PcmEncoding::F32).unwrap();
    let mut buffer = Buffer::new(fmt, 8).unwrap();
    let mut lock = buffer.lock(0, 8).unwrap();
    lock.first[..4].copy_from_slice(&f32::NAN.to_le_bytes());
    assert_eq!(buffer.unlock(lock.clone()), Err(Error::InvalidArgument));
    let mut duplicate = buffer.duplicate();
    duplicate.play(false);
    let mut output = [0.; 4];
    duplicate.mix(&mut output, &Listener::default()).unwrap();
    assert_eq!(output, [0.; 4]);
    lock.first[..4].copy_from_slice(&0.5f32.to_le_bytes());
    buffer.unlock(lock).unwrap();
}

#[test]
fn bounded_deterministic_state_machine_corpus() {
    let mut seed = 0x6bd0_37e4u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    for _ in 0..128 {
        let frames = (next() % 64 + 1) as usize;
        let data: Vec<i16> = (0..frames).map(|_| next() as i16).collect();
        let mut buffer = voice(48_000, &data);
        for _ in 0..128 {
            match next() % 6 {
                0 => buffer.play(next() & 1 == 0),
                1 => buffer.stop(),
                2 => {
                    let _ = buffer.set_position(next() as usize % (frames * 3));
                }
                3 => {
                    let _ = buffer.set_frequency(next() % 250_000);
                }
                4 => {
                    let offset = next() as usize % (frames * 3);
                    let len = next() as usize % (frames * 3);
                    if let Ok(mut lock) = buffer.lock(offset, len) {
                        assert_eq!(lock.first.len() + lock.second.len(), len);
                        lock.first.fill(next() as u8);
                        buffer.unlock(lock).unwrap();
                    }
                }
                _ => {
                    let mut mix = [0.; 62];
                    buffer.mix(&mut mix, &Listener::default()).unwrap();
                    assert!(mix.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
                }
            }
            assert!(buffer.cursors().0 < frames * 2);
            assert!(buffer.cursors().1 < frames * 2);
        }
    }
}

#[test]
fn effect_controls_and_dry_signal_oracles() {
    // Zero wet mix is a dry passthrough even with substantial modulation.
    for effect in [
        Effect::Chorus {
            wet_dry_mix: 0.,
            depth: 80.,
            feedback: 50.,
            frequency: 2.,
            waveform: 1,
            delay: 10.,
            phase: 2,
        },
        Effect::Flanger {
            wet_dry_mix: 0.,
            depth: 80.,
            feedback: -30.,
            frequency: 2.,
            waveform: 0,
            delay: 2.,
            phase: 2,
        },
        Effect::ParamEq {
            center: 1000.,
            bandwidth: 6.,
            gain: 0.,
        },
        Effect::Compressor {
            gain: 0.,
            attack: 20.,
            release: 200.,
            threshold: -20.,
            ratio: 1.,
            predelay: 0.,
        },
    ] {
        let mut buffer = voice(48_000, &[16_384; 128]);
        buffer.set_effects(vec![effect]).unwrap();
        buffer.play(false);
        let mut mix = [0.; 256];
        buffer.mix(&mut mix, &Listener::default()).unwrap();
        assert_eq!(mix, [0.5; 256]);
    }
    let mut buffer = voice(48_000, &[16_384; 96]);
    buffer
        .set_effects(vec![Effect::Gargle {
            rate_hz: 1000,
            wave_shape: 1,
        }])
        .unwrap();
    buffer.play(false);
    let mut mix = [0.; 192];
    buffer.mix(&mut mix, &Listener::default()).unwrap();
    // A 1kHz square modulation has 24 frames in each half-period.
    assert_eq!(&mix[..46], &[0.5; 46]);
    assert_eq!(&mix[50..94], &[0.; 44]);
    assert_eq!(&mix[98..142], &[0.5; 44]);
}

#[test]
fn reverb_and_distortion_impulses_are_finite() {
    let mut pcm = [0; 3000];
    pcm[0] = 16_384;
    let mut buffer = voice(48_000, &pcm);
    buffer
        .set_effects(vec![Effect::WavesReverb {
            in_gain: 0.,
            reverb_mix: 0.,
            reverb_time: 200.,
            high_freq_rt_ratio: 0.5,
        }])
        .unwrap();
    buffer.play(false);
    let mut mix = [0.; 6000];
    buffer.mix(&mut mix, &Listener::default()).unwrap();
    assert_eq!(mix[0], 0.5);
    assert_eq!(mix[1], 0.5);
    // First comb tap at round(29.7 * 48)=1426 frames:
    // gain 1/4 through the comb sum, then (-1/2)^2 for the all-pass stages.
    assert!(mix[2..2 * 1426].iter().all(|x| *x == 0.0));
    assert_eq!(mix[2 * 1426], 0.03125);
    // The first reflection of the 1.7 ms all-pass section arrives 82
    // frames later, with gain 3/4 after the first stage's -1/2.
    assert_eq!(mix[2 * (1426 + 82) + 1], -0.046875);
    assert!(mix.iter().all(|x| x.is_finite()));

    let mut buffer = voice(48_000, &pcm);
    buffer
        .set_effects(vec![Effect::Distortion {
            gain: -10.,
            edge: 50.,
            post_eq_center_frequency: 1800.,
            post_eq_bandwidth: 1500.,
            pre_lowpass_cutoff: 3000.,
        }])
        .unwrap();
    buffer.play(false);
    let mut mix = [0.; 6000];
    buffer.mix(&mut mix, &Listener::default()).unwrap();
    assert_ne!(mix[0], 0.5);
    assert_ne!(mix[2], 0.);
    assert!(mix.iter().all(|x| x.is_finite()));
}

#[test]
fn exact_notification_endpoints_start_wrap_and_stop() {
    let positions = vec![
        Notification {
            offset: 0,
            event: 1,
        },
        Notification {
            offset: 2,
            event: 2,
        },
        Notification {
            offset: 4,
            event: 3,
        },
        Notification {
            offset: 7,
            event: 4,
        },
        Notification {
            offset: STOP_NOTIFICATION,
            event: 5,
        },
    ];

    let mut playback = voice(48_000, &[0; 4]);
    playback.set_notifications(positions.clone()).unwrap();
    playback.play(true);
    assert_eq!(playback.drain_notifications(), [1]);
    playback.mix(&mut [0.; 2], &Listener::default()).unwrap();
    assert_eq!(playback.cursors().0, 2);
    assert_eq!(playback.drain_notifications(), [2]);
    playback.mix(&mut [0.; 2], &Listener::default()).unwrap();
    assert_eq!(playback.drain_notifications(), [3]);
    playback.mix(&mut [0.; 4], &Listener::default()).unwrap();
    assert_eq!(playback.cursors().0, 0);
    assert_eq!(playback.drain_notifications(), [4, 1]);
    playback.stop();
    assert_eq!(playback.drain_notifications(), [5]);

    playback.play(false);
    assert_eq!(playback.drain_notifications(), [1]);
    playback.mix(&mut [0.; 8], &Listener::default()).unwrap();
    assert!(!playback.is_playing());
    assert_eq!(playback.drain_notifications(), [2, 3, 4, 5]);

    let mut capture = Capture::new(format(48_000), 8).unwrap();
    capture.set_notifications(positions).unwrap();
    capture.start(true);
    assert_eq!(capture.drain_notifications(), [1]);
    capture.start(false);
    assert!(capture.is_looping());
    assert!(capture.drain_notifications().is_empty());
    capture.feed(&[[0.; 2]]).unwrap();
    assert_eq!(capture.cursors().0, 2);
    assert_eq!(capture.drain_notifications(), [2]);
    capture.feed(&[[0.; 2]; 3]).unwrap();
    assert!(capture.is_capturing());
    assert_eq!(capture.drain_notifications(), [3, 4, 1]);
    capture.stop();
    assert_eq!(capture.drain_notifications(), [5]);

    capture.start(false);
    assert_eq!(capture.drain_notifications(), [1]);
    capture.start(true);
    assert!(!capture.is_looping());
    capture.feed(&[[0.; 2]; 4]).unwrap();
    assert!(!capture.is_capturing());
    assert_eq!(capture.drain_notifications(), [2, 3, 4, 5]);
}

#[test]
fn immediate_full_spatial_update_supersedes_deferred() {
    let mut buffer = voice(48_000, &[0; 4]);
    let deferred = Spatial {
        position: [1., 0., 0.],
        ..Spatial::default()
    };
    let immediate = Spatial {
        position: [0., 2., 0.],
        ..Spatial::default()
    };
    buffer.set_spatial(deferred, true).unwrap();
    buffer.set_spatial(immediate, false).unwrap();
    assert_eq!(buffer.spatial(), Some(immediate));
    assert_eq!(buffer.pending_spatial(), Some(immediate));
    buffer.commit_deferred();
    assert_eq!(buffer.spatial(), Some(immediate));
}

#[test]
fn shared_ring_lock_prevents_setfx() {
    let mut buffer = voice(48_000, &[0; 4]);
    let mut duplicate = buffer.duplicate();
    let lock = buffer.lock(0, 4).unwrap();
    let effect = Effect::Gargle {
        rate_hz: 100,
        wave_shape: 0,
    };
    assert_eq!(duplicate.set_effects(vec![effect]), Err(Error::InvalidCall));
    assert!(duplicate.effects().is_empty());
    buffer.unlock(lock).unwrap();
    duplicate.set_effects(vec![effect]).unwrap();
    assert_eq!(duplicate.effects(), [effect]);
}

#[test]
fn skipped_playback_retains_fractional_cursor_and_notifications() {
    let data = [0, 8192, 16_384, -8192, -16_384];
    let mut rendered = voice(44_100, &data);
    let mut skipped = voice(44_100, &data);
    for buffer in [&mut rendered, &mut skipped] {
        buffer
            .set_notifications(vec![
                Notification {
                    offset: 0,
                    event: 1,
                },
                Notification {
                    offset: 4,
                    event: 2,
                },
                Notification {
                    offset: STOP_NOTIFICATION,
                    event: 3,
                },
            ])
            .unwrap();
        buffer.set_position(6).unwrap();
        buffer.play(true);
    }
    let listener = Listener::default();
    rendered.mix(&mut [0.; 246], &listener).unwrap();
    skipped.skip(123, &listener).unwrap();
    assert_eq!(rendered.cursors(), skipped.cursors());
    assert_eq!(
        rendered.drain_notifications(),
        skipped.drain_notifications()
    );
    let mut a = [0.; 32];
    let mut b = [0.; 32];
    rendered.mix(&mut a, &listener).unwrap();
    skipped.mix(&mut b, &listener).unwrap();
    assert_eq!(a, b);
    let mut huge = voice(44_100, &data);
    huge.play(true);
    huge.skip(u64::MAX, &listener).unwrap();
    let expected = (u128::from(u64::MAX) * 44_100 / 48_000 % data.len() as u128) as usize;
    assert_eq!(huge.cursors().0, expected * 2);
    let mut once = voice(44_100, &data);
    once.set_notifications(vec![Notification {
        offset: STOP_NOTIFICATION,
        event: 3,
    }])
    .unwrap();
    once.play(false);
    once.skip(u64::MAX, &listener).unwrap();
    assert!(!once.is_playing());
    assert_eq!(once.cursors().0, 0);
    assert_eq!(once.drain_notifications(), [3]);
}

#[test]
fn skipped_capture_matches_silence_and_preserves_phase() {
    let format = PcmFormat::new(1, 44_100, PcmEncoding::U8).unwrap();
    let mut fed = Capture::new(format, 7).unwrap();
    let mut skipped = Capture::new(format, 7).unwrap();
    for cap in [&mut fed, &mut skipped] {
        cap.set_notifications(vec![
            Notification {
                offset: 0,
                event: 1,
            },
            Notification {
                offset: 3,
                event: 2,
            },
        ])
        .unwrap();
        cap.start(true);
        cap.feed(&[[0.75; 2]; 9]).unwrap();
        cap.drain_notifications();
    }
    fed.feed(&[[0.; 2]; 101]).unwrap();
    skipped.skip(101);
    assert_eq!(fed.cursors(), skipped.cursors());
    assert_eq!(fed.drain_notifications(), skipped.drain_notifications());
    for cap in [&mut fed, &mut skipped] {
        let lock = cap.lock(0, 7).unwrap();
        assert_eq!(lock.first, [128; 7]);
        cap.unlock(lock).unwrap();
        cap.feed(&[[0.25; 2]; 2]).unwrap();
    }
    assert_eq!(fed.cursors(), skipped.cursors());
    assert_eq!(
        fed.lock(0, 7).unwrap().first,
        skipped.lock(0, 7).unwrap().first
    );

    let mut huge = Capture::new(format, 7).unwrap();
    huge.start(true);
    huge.skip(u64::MAX);
    let expected = (u128::from(u64::MAX) * 44_100 / 48_000 % 7) as usize;
    assert_eq!(huge.cursors().0, expected);
    let mut once = Capture::new(format, 7).unwrap();
    once.set_notifications(vec![Notification {
        offset: STOP_NOTIFICATION,
        event: 3,
    }])
    .unwrap();
    once.start(false);
    once.skip(u64::MAX);
    assert!(!once.is_capturing());
    assert_eq!(once.cursors().0, 0);
    assert_eq!(once.drain_notifications(), [3]);
}

#[test]
fn six_channel_pcm_known_answers_and_capture_layout() {
    // Each vector independently encodes L=.5, R=-.5, C=.25,
    // LFE=.75, SL=.5, SR=-.25. Therefore left=.5+.75/sqrt(2)
    // and right=-.5; LFE contributes nothing.
    for (encoding, encoded, captured) in [
        (
            PcmEncoding::U8,
            vec![192, 64, 160, 224, 192, 96],
            vec![192, 64, 128, 128, 128, 128],
        ),
        (
            PcmEncoding::I16,
            vec![0, 64, 0, 192, 0, 32, 0, 96, 0, 64, 0, 224],
            vec![0, 64, 0, 192, 0, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            PcmEncoding::I24,
            vec![0, 0, 64, 0, 0, 192, 0, 0, 32, 0, 0, 96, 0, 0, 64, 0, 0, 224],
            vec![0, 0, 64, 0, 0, 192, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            PcmEncoding::I32,
            vec![
                0, 0, 0, 64, 0, 0, 0, 192, 0, 0, 0, 32, 0, 0, 0, 96, 0, 0, 0, 64, 0, 0, 0, 224,
            ],
            vec![
                0, 0, 0, 64, 0, 0, 0, 192, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
        (
            PcmEncoding::F32,
            vec![
                0, 0, 0, 63, 0, 0, 0, 191, 0, 0, 128, 62, 0, 0, 64, 63, 0, 0, 0, 63, 0, 0, 128, 190,
            ],
            vec![
                0, 0, 0, 63, 0, 0, 0, 191, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        ),
    ] {
        let format = PcmFormat::new(6, 48_000, encoding).unwrap();
        assert_eq!(format.block_align(), encoded.len());
        let decoded = decode_frame(format, &encoded).unwrap();
        near(decoded[0], (0.5 + 0.75 / 2_f64.sqrt()) as f32);
        near(decoded[1], -0.5);
        let mut buffer = Buffer::new(format, encoded.len()).unwrap();
        let mut lock = buffer.lock(0, encoded.len()).unwrap();
        lock.first.copy_from_slice(&encoded);
        buffer.unlock(lock).unwrap();
        buffer.play(false);
        let mut mix = [0.; 2];
        buffer.mix(&mut mix, &Listener::default()).unwrap();
        assert_eq!(mix, decoded);

        let mut capture = Capture::new(format, captured.len()).unwrap();
        capture.start(false);
        capture.feed(&[[0.5, -0.5]]).unwrap();
        let lock = capture.lock(0, captured.len()).unwrap();
        assert_eq!(lock.first, captured);
    }
    let format = PcmFormat::new(6, 48_000, PcmEncoding::F32).unwrap();
    let mut invalid = [0; 24];
    invalid[12..16].copy_from_slice(&f32::NAN.to_le_bytes());
    assert_eq!(decode_frame(format, &invalid), Err(Error::InvalidArgument));
    for channels in [0, 3, 4, 5, 7, 8] {
        assert_eq!(
            PcmFormat::new(channels, 48000, PcmEncoding::I16),
            Err(Error::InvalidArgument)
        );
    }
}

#[test]
fn peaking_biquad_extreme_controls_stay_finite() {
    let mut sample = [0i16; 4096];
    sample[0] = 16_384;
    for center in [80.0, 16_000.0] {
        for bandwidth in [1.0, 36.0] {
            for gain in [-15.0, 15.0] {
                let mut buffer = voice(48_000, &sample);
                buffer
                    .set_effects(vec![Effect::ParamEq {
                        center,
                        bandwidth,
                        gain,
                    }])
                    .unwrap();
                buffer.play(true);
                let mut output = [0.0; 8192];
                buffer.mix(&mut output, &Listener::default()).unwrap();
                assert!(output.iter().all(|value| value.is_finite()));
                assert!(output[0].abs() > 0.0);
                // For a stable audio-rate biquad the impulse must decay.
                assert!(output[output.len() - 2].abs() < output[0].abs());
            }
        }
    }
}

#[test]
fn invalid_effect_and_notification_corpus_preserves_state() {
    let mut seed = 0x975b_f032u32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let mut buffer = voice(48_000, &[16_384; 4]);
    let valid = Effect::Gargle {
        rate_hz: 1000,
        wave_shape: 1,
    };
    buffer.set_effects(vec![valid]).unwrap();
    buffer
        .set_notifications(vec![Notification {
            offset: 2,
            event: 10,
        }])
        .unwrap();

    for _ in 0..10_000 {
        // A valid event and an invalid one in the same update verify atomicity.
        let first = Notification {
            offset: (next() % 8) as usize,
            event: u64::from(next()) + 1,
        };
        let invalid = match next() % 3 {
            0 => vec![
                first,
                Notification {
                    offset: 8 + (next() % 1024) as usize,
                    event: 1,
                },
            ],
            1 => vec![
                first,
                Notification {
                    offset: (next() % 8) as usize,
                    event: 0,
                },
            ],
            _ => vec![first; 65],
        };
        assert!(buffer.set_notifications(invalid).is_err());

        let bad = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -100_001.0,
            100_001.0,
        ][(next() % 5) as usize];
        let effect = match next() % 8 {
            0 => Effect::Echo {
                wet_dry_mix: 50.0,
                feedback: bad,
                left_delay: 10.0,
                right_delay: 20.0,
                pan_delay: false,
            },
            1 => Effect::Chorus {
                wet_dry_mix: 50.0,
                depth: 80.0,
                feedback: bad,
                frequency: 2.0,
                waveform: 1,
                delay: 10.0,
                phase: 2,
            },
            2 => Effect::Flanger {
                wet_dry_mix: 50.0,
                depth: 80.0,
                feedback: bad,
                frequency: 2.0,
                waveform: 0,
                delay: 2.0,
                phase: 2,
            },
            3 => Effect::Distortion {
                gain: bad,
                edge: 50.0,
                post_eq_center_frequency: 1800.0,
                post_eq_bandwidth: 1500.0,
                pre_lowpass_cutoff: 3000.0,
            },
            4 => Effect::Compressor {
                gain: 0.0,
                attack: 20.0,
                release: 200.0,
                threshold: bad,
                ratio: 2.0,
                predelay: 0.0,
            },
            5 => Effect::ParamEq {
                center: 1000.0,
                bandwidth: bad,
                gain: 6.0,
            },
            6 => Effect::Gargle {
                rate_hz: 1001 + next() % 100_000,
                wave_shape: next() % 2,
            },
            _ => Effect::WavesReverb {
                in_gain: 0.0,
                reverb_mix: 0.0,
                reverb_time: bad,
                high_freq_rt_ratio: 0.5,
            },
        };
        assert_eq!(
            buffer.set_effects(vec![valid, effect]),
            Err(Error::InvalidArgument)
        );
        assert_eq!(buffer.set_effect(0, effect), Err(Error::InvalidArgument));
        assert_eq!(buffer.effects(), [valid]);
    }

    buffer.play(false);
    buffer.mix(&mut [0.0; 8], &Listener::default()).unwrap();
    assert_eq!(buffer.drain_notifications(), [10]);
}

#[test]
fn listener_basis_and_minimum_cone_volume() {
    let listener = Listener {
        front: [0., 0., 2.],
        top: [0., 3., 1.],
        ..Listener::default()
    }
    .orthonormalized()
    .unwrap();
    assert_eq!(listener.front, [0., 0., 1.]);
    assert_eq!(listener.top, [0., 1., 0.]);
    let mut buffer = voice(48_000, &[16_384; 4]);
    buffer
        .set_spatial(
            Spatial {
                position: [0., 0., 1.],
                cone_orientation: [0., 0., 1.],
                inside_cone_angle: 90,
                outside_cone_angle: 180,
                cone_outside_volume: -10_000,
                ..Spatial::default()
            },
            false,
        )
        .unwrap();
    buffer.play(false);
    let mut output = [0.; 2];
    buffer.mix(&mut output, &listener).unwrap();
    assert_eq!(output, [0., 0.]);
}
