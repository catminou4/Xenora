// SPDX-License-Identifier: GPL-3.0-or-later

//! Source voices consume bounded XMA2 packet reads and the independent codec
//! vectors through the normal renderer and its playback clock.

use xenora_xaudio2::clock::ProcessingEvent;
use xenora_xaudio2::{BufferDesc, EngineId, Error, Event, Runtime, VoiceId, WaveFormat};

const AUDIO: u64 = 0x1000;
const MONO: &[u8] = include_bytes!("xma_vectors/mono.xma");
const RAW: &[u8] = include_bytes!("xma_vectors/mono.f32");

fn voice() -> (Runtime, EngineId, VoiceId) {
    configured_voice(1, 2048, 1)
}

fn configured_voice(
    channels: u16,
    bytes_per_block: u32,
    blocks: u16,
) -> (Runtime, EngineId, VoiceId) {
    configured_voice_master(channels, bytes_per_block, blocks, 2)
}

fn configured_voice_master(
    channels: u16,
    bytes_per_block: u32,
    blocks: u16,
    master_channels: u32,
) -> (Runtime, EngineId, VoiceId) {
    let mut header = [0u8; 52];
    header[0..2].copy_from_slice(&0x166u16.to_le_bytes());
    header[2..4].copy_from_slice(&channels.to_le_bytes());
    header[4..8].copy_from_slice(&48_000u32.to_le_bytes());
    header[8..12].copy_from_slice(&64_000u32.to_le_bytes());
    header[12..14].copy_from_slice(&(channels * 2).to_le_bytes());
    header[14..16].copy_from_slice(&16u16.to_le_bytes());
    header[16..18].copy_from_slice(&34u16.to_le_bytes());
    header[18..20].copy_from_slice(&channels.div_ceil(2).to_le_bytes());
    let mask: u32 = match channels {
        1 => 0x4,
        2 => 0x3,
        4 => 0x33,
        6 => 0x3f,
        _ => panic!("unsupported test configuration"),
    };
    header[20..24].copy_from_slice(&mask.to_le_bytes());
    header[24..28].copy_from_slice(&1536u32.to_le_bytes());
    header[28..32].copy_from_slice(&bytes_per_block.to_le_bytes());
    header[32..36].copy_from_slice(&64u32.to_le_bytes());
    header[36..40].copy_from_slice(&800u32.to_le_bytes());
    header[40..44].copy_from_slice(&128u32.to_le_bytes());
    header[44..48].copy_from_slice(&80u32.to_le_bytes());
    header[48..50].copy_from_slice(&[1, 4]);
    header[50..52].copy_from_slice(&blocks.to_le_bytes());
    let mut rt = Runtime::new();
    let engine = rt.create_engine(0, 1).unwrap();
    rt.create_mastering_voice(engine, master_channels, 48_000, 0, 0, 0, 6)
        .unwrap();
    let format = WaveFormat::parse(&header).unwrap();
    let voice = rt
        .create_source_voice(engine, &format, 0, 1024.0, 0, 0, 0)
        .unwrap();
    (rt, engine, voice)
}

fn desc(context: u64) -> BufferDesc {
    BufferDesc {
        flags: 0,
        audio_data: AUDIO,
        audio_bytes: MONO.len() as u32,
        play_begin: 0,
        play_length: 0,
        loop_begin: 0,
        loop_length: 0,
        loop_count: 0,
        context,
    }
}

fn read(address: u64, data: &mut [u8]) -> Result<(), Error> {
    assert_eq!(data.len(), 2048);
    assert_eq!(address, AUDIO);
    data.copy_from_slice(MONO);
    Ok(())
}

fn expected(cursor: usize) -> f32 {
    let offset = (cursor + 512) * 4;
    f32::from_le_bytes(RAW[offset..offset + 4].try_into().unwrap())
}

#[test]
fn xma_voice_plays_metadata_region_and_loops_incrementally() {
    let (mut rt, engine, voice) = voice();
    rt.submit_source_buffer(voice, &desc(7), 0).unwrap();
    rt.start(voice, 0, 0).unwrap();
    let mut actual = Vec::new();
    let mut events = Vec::new();
    let mut read_count = 0;
    for frames in [79, 23, 500, 278] {
        let (pcm, notices) = rt
            .render_engine(engine, frames, |address, data| {
                read_count += 1;
                read(address, data)
            })
            .unwrap();
        actual.extend(pcm);
        events.extend(notices);
    }
    // The metadata defines [64,864) with one additional pass through
    // [128,208). The independent raw decoder oracle includes priming output.
    let coordinates = (64..208).chain(128..864);
    for (pcm, cursor) in actual.as_chunks::<2>().0.iter().zip(coordinates) {
        let sample = expected(cursor);
        assert!((pcm[0] - sample).abs() < 2e-7);
        assert!((pcm[1] - sample).abs() < 2e-7);
    }
    assert_eq!(actual.len(), 880 * 2);
    let expected_loop = include_bytes!("xma_vectors/loop-finite.f32")
        .as_chunks::<4>()
        .0;
    assert_eq!(actual.len(), expected_loop.len() * 2);
    for (stereo, expected) in actual.as_chunks::<2>().0.iter().zip(expected_loop) {
        let expected = f32::from_le_bytes(*expected);
        assert!((stereo[0] - expected).abs() < 2e-7);
        assert!((stereo[1] - expected).abs() < 2e-7);
    }
    let playback: Vec<_> = events
        .into_iter()
        .filter_map(|(_, event)| match event {
            ProcessingEvent::Playback(event) => Some(event),
            _ => None,
        })
        .collect();
    assert_eq!(
        playback,
        [
            Event::BufferStart { context: 7 },
            Event::LoopEnd { context: 7 },
            Event::BufferEnd { context: 7 }
        ]
    );
    assert_eq!(rt.state(voice, 0).unwrap().samples_played, 880);
    assert_eq!(rt.state(voice, 0).unwrap().buffers_queued, 0);
    assert_eq!(read_count, 1);
}

#[test]
fn xma_packet_read_failure_does_not_commit_queue_or_decoder_progress() {
    let (mut rt, engine, voice) = voice();
    rt.submit_source_buffer(voice, &desc(19), 0).unwrap();
    rt.start(voice, 0, 0).unwrap();
    let before = rt.state(voice, 0).unwrap();
    assert!(matches!(
        rt.render_engine(engine, 10, |_, _| Err(Error::Pointer("test packet read"))),
        Err(Error::Pointer(_))
    ));
    assert_eq!(rt.state(voice, 0).unwrap(), before);
    let (pcm, _) = rt.render_engine(engine, 10, read).unwrap();
    assert!((pcm[0] - expected(64)).abs() < 2e-7);
    assert_eq!(rt.state(voice, 0).unwrap().samples_played, 10);
    rt.stop(voice, 0, 0).unwrap();
    assert_eq!(
        rt.flush_source_buffers(voice).unwrap(),
        [Event::BufferEnd { context: 19 }]
    );
    rt.submit_source_buffer(voice, &desc(20), 0).unwrap();
    rt.start(voice, 0, 0).unwrap();
    let (again, _) = rt.render_engine(engine, 10, read).unwrap();
    assert_eq!(again, pcm);
}

#[test]
fn xma_final_overlap_and_independent_submissions_release_the_queue() {
    let (mut rt, engine, voice) = voice();
    let mut first = desc(9);
    first.play_begin = 1024;
    first.play_length = 512;
    // The oracle's third encoded frame is silent, so the final tail is zero.
    let mut second = desc(10);
    second.flags = xenora_xaudio2::consts::XAUDIO2_END_OF_STREAM;
    second.play_begin = 128;
    second.play_length = 128;
    rt.submit_source_buffer(voice, &first, 0).unwrap();
    rt.submit_source_buffer(voice, &second, 0).unwrap();
    rt.start(voice, 0, 0).unwrap();
    let (pcm, events) = rt.render_engine(engine, 640, read).unwrap();
    assert_eq!(&pcm[..1024], &[0.0; 1024]);
    for (i, stereo) in pcm[1024..].as_chunks::<2>().0.iter().enumerate() {
        assert!((stereo[0] - expected(128 + i)).abs() < 2e-7);
        assert_eq!(stereo[0], stereo[1]);
    }
    let playback: Vec<_> = events
        .into_iter()
        .filter_map(|(_, event)| match event {
            ProcessingEvent::Playback(event) => Some(event),
            _ => None,
        })
        .collect();
    assert_eq!(
        playback,
        [
            Event::BufferStart { context: 9 },
            Event::BufferEnd { context: 9 },
            Event::BufferStart { context: 10 },
            Event::BufferEnd { context: 10 },
            Event::StreamEnd
        ]
    );
    assert_eq!(rt.state(voice, 0).unwrap().buffers_queued, 0);
    assert_eq!(rt.state(voice, 0).unwrap().samples_played, 0);
}

#[test]
fn xma_explicit_region_alignment_is_checked_at_submission() {
    let (mut rt, _, voice) = voice();
    let mut invalid = desc(1);
    invalid.play_begin = 1;
    invalid.play_length = 128;
    assert!(matches!(
        rt.submit_source_buffer(voice, &invalid, 0),
        Err(Error::InvalidArg(_))
    ));
    assert_eq!(rt.state(voice, 0).unwrap().buffers_queued, 0);
}

#[test]
fn xma_high_ratio_validates_every_retired_buffer_and_rolls_back_on_error() {
    let (mut rt, engine, voice) = voice();
    let mut first = desc(1);
    first.play_length = 128;
    rt.submit_source_buffer(voice, &first, 0).unwrap();
    let mut second = first;
    second.context = 2;
    second.audio_data = AUDIO + 2048;
    rt.submit_source_buffer(voice, &second, 0).unwrap();
    rt.set_frequency_ratio(voice, 1024.0, 0).unwrap();
    rt.start(voice, 0, 0).unwrap();
    let before = rt.state(voice, 0).unwrap();
    let result = rt
        .render_engine_segment_unclipped(engine, 1, |addr, output| {
            if addr == AUDIO {
                read(addr, output)
            } else {
                Err(Error::Pointer("skipped packet unavailable"))
            }
        })
        .unwrap_err();
    assert_eq!(result.context, 2);
    assert_eq!(rt.state(voice, 0).unwrap(), before);
    let (_, events) = rt
        .render_engine(engine, 1, |_, output| {
            output.copy_from_slice(MONO);
            Ok(())
        })
        .unwrap();
    assert!(events.contains(&(
        voice,
        ProcessingEvent::Playback(Event::BufferEnd { context: 2 })
    )));
    assert_eq!(rt.state(voice, 0).unwrap().buffers_queued, 0);
}

#[test]
fn xma_callback_residual_checks_packet_after_buffer_start_and_before_end() {
    let (mut rt, engine, voice) = voice();
    let mut first = desc(1);
    first.play_length = 128;
    rt.submit_source_buffer(voice, &first, 0).unwrap();
    let mut second = first;
    second.context = 2;
    second.audio_data = AUDIO + 2048;
    rt.submit_source_buffer(voice, &second, 0).unwrap();
    rt.set_source_callbacks(voice, true).unwrap();
    rt.set_frequency_ratio(voice, 1024.0, 0).unwrap();
    rt.start(voice, 0, 0).unwrap();
    assert_eq!(
        rt.prepare_render_events_with(engine, |_, _| panic!("read before start"))
            .unwrap(),
        [(
            voice,
            ProcessingEvent::Playback(Event::BufferStart { context: 1 })
        )]
    );
    let (_, events) = rt.render_engine_segment_unclipped(engine, 1, read).unwrap();
    assert_eq!(
        events,
        [(
            voice,
            ProcessingEvent::Playback(Event::BufferEnd { context: 1 })
        )]
    );
    assert_eq!(
        rt.finish_render_events_with(engine, |_, _| panic!("read before start"))
            .unwrap(),
        [(
            voice,
            ProcessingEvent::Playback(Event::BufferStart { context: 2 })
        )]
    );
    let before = rt.state(voice, 0).unwrap();
    let failure = rt
        .finish_render_events_with(engine, |_, _| Err(Error::Pointer("unreadable residual")))
        .unwrap_err();
    assert_eq!(failure.context, 2);
    assert_eq!(rt.state(voice, 0).unwrap(), before);
    assert_eq!(
        rt.finish_render_events_with(engine, |address, output| {
            assert_eq!(address, AUDIO + 2048);
            output.copy_from_slice(MONO);
            Ok(())
        })
        .unwrap(),
        [(
            voice,
            ProcessingEvent::Playback(Event::BufferEnd { context: 2 })
        )]
    );
    assert_eq!(rt.state(voice, 0).unwrap().buffers_queued, 0);
}

#[test]
fn xma_fragmented_extent_waits_then_matches_contiguous_pcm_and_callbacks() {
    let data = include_bytes!("xma_vectors/surround.xma");
    let (mut contiguous, engine, voice) = configured_voice(6, 2048, 3);
    let mut whole = desc(10);
    whole.audio_bytes = data.len() as u32;
    contiguous.submit_source_buffer(voice, &whole, 0).unwrap();
    contiguous.start(voice, 0, 0).unwrap();
    let (reference, _) = contiguous
        .render_engine(engine, 880, |address, output| {
            let offset = (address - AUDIO) as usize;
            output.copy_from_slice(&data[offset..offset + output.len()]);
            Ok(())
        })
        .unwrap();

    let (mut fragmented, engine, voice) = configured_voice(6, 2048, 3);
    fragmented.set_source_callbacks(voice, true).unwrap();
    let addresses = [AUDIO, AUDIO + 0x10000, AUDIO + 0x20000];
    let mut fragments = addresses.map(|address| {
        let mut part = desc(address);
        part.audio_data = address;
        part
    });
    fragments[2].flags = xenora_xaudio2::consts::XAUDIO2_END_OF_STREAM;
    fragmented
        .submit_source_buffer(voice, &fragments[0], 0)
        .unwrap();
    fragmented.start(voice, 0, 0).unwrap();
    assert_eq!(fragmented.state(voice, 0).unwrap().buffers_queued, 1);
    assert!(
        fragmented
            .prepare_render_events_with(engine, |_, _| panic!("incomplete read"))
            .unwrap()
            .is_empty()
    );
    let (silence, _) = fragmented
        .render_engine_segment_unclipped(engine, 8, |_, _| panic!("incomplete read"))
        .unwrap();
    assert_eq!(silence, [0.0; 16]);
    for fragment in &fragments[1..] {
        fragmented.submit_source_buffer(voice, fragment, 0).unwrap();
    }
    assert_eq!(fragmented.state(voice, 0).unwrap().buffers_queued, 3);
    let starts = fragmented
        .prepare_render_events_with(engine, |_, _| panic!("read before start"))
        .unwrap();
    assert_eq!(
        starts,
        addresses.map(|context| (
            voice,
            ProcessingEvent::Playback(Event::BufferStart { context })
        ))
    );
    let mut output = Vec::new();
    let mut events = Vec::new();
    let mut read_fragment = |address, output: &mut [u8]| {
        let index = addresses
            .iter()
            .position(|&fragment| fragment == address)
            .expect("fragment address");
        output.copy_from_slice(&data[index * 2048..(index + 1) * 2048]);
        Ok(())
    };
    let mut remaining = 880;
    while remaining > 0 {
        let limit = fragmented.render_segment_limit(engine, remaining).unwrap();
        let (pcm, notices) = fragmented
            .render_engine_segment_unclipped(engine, limit, &mut read_fragment)
            .unwrap();
        output.extend(pcm.into_iter().map(|sample| sample.clamp(-1.0, 1.0) as f32));
        events.extend(notices);
        remaining -= limit;
        events.extend(
            fragmented
                .prepare_render_events_with(engine, &mut read_fragment)
                .unwrap(),
        );
    }
    assert_eq!(output, reference);
    assert_eq!(
        events,
        [
            (
                voice,
                ProcessingEvent::Playback(Event::LoopEnd {
                    context: addresses[0]
                })
            ),
            (
                voice,
                ProcessingEvent::Playback(Event::BufferEnd {
                    context: addresses[0]
                })
            ),
            (
                voice,
                ProcessingEvent::Playback(Event::BufferEnd {
                    context: addresses[1]
                })
            ),
            (
                voice,
                ProcessingEvent::Playback(Event::BufferEnd {
                    context: addresses[2]
                })
            ),
            (voice, ProcessingEvent::Playback(Event::StreamEnd)),
        ]
    );
    assert_eq!(fragmented.state(voice, 0).unwrap().buffers_queued, 0);
    assert_eq!(fragmented.state(voice, 0).unwrap().samples_played, 0);
}

#[test]
fn xma_pending_fragment_flush_and_nominal_bytes_required() {
    let (mut rt, engine, voice) = configured_voice(1, 4096, 1);
    rt.start(voice, 0, 0).unwrap();
    rt.submit_source_buffer(voice, &desc(5), 0).unwrap();
    assert_eq!(rt.diagnostics().queued_buffers, 1);
    assert_eq!(rt.diagnostics().queued_bytes, 2048);
    assert!(matches!(
        rt.set_source_sample_rate(voice, 44_100),
        Err(Error::InvalidCall(_))
    ));
    assert_eq!(
        rt.engine_pass_starts(engine).unwrap(),
        [(voice, ProcessingEvent::PassStart(2048))]
    );
    assert_eq!(
        rt.flush_source_buffers(voice).unwrap(),
        [Event::BufferEnd { context: 5 }]
    );
    assert_eq!(rt.state(voice, 0).unwrap().buffers_queued, 0);
    rt.set_frequency_ratio(voice, 2.0, 0).unwrap();
    assert_eq!(
        rt.engine_pass_starts(engine).unwrap(),
        [(voice, ProcessingEvent::PassStart(8192))]
    );
}

#[test]
fn quad_xma_default_routing_matches_independent_first_two_stereo_streams() {
    // Build a quad packet extent from the first two stereo streams of the
    // analytic 5.1 witness. Each packet's successor skips the other stream.
    let surround = include_bytes!("xma_vectors/surround.xma");
    let mut quad = surround[..4096].to_vec();
    quad[3] = 1;
    quad[2048 + 3] = 1;
    let raw = include_bytes!("xma_vectors/surround.f32");
    let gain = core::f32::consts::FRAC_1_SQRT_2;
    for master_channels in [1, 2, 6] {
        let (mut rt, engine, voice) = configured_voice_master(4, 2048, 2, master_channels);
        let matrix = rt.output_sends(voice).unwrap()[0].1;
        let expected = match master_channels {
            1 => vec![0.5, 0.5, 0.5 * gain, 0.5 * gain],
            2 => vec![1.0, 0.0, gain, 0.0, 0.0, 1.0, 0.0, gain],
            6 => vec![
                1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
            ],
            _ => unreachable!(),
        };
        assert_eq!(matrix, expected);
        let mut whole = desc(1);
        whole.audio_bytes = 4096;
        rt.submit_source_buffer(voice, &whole, 0).unwrap();
        rt.start(voice, 0, 0).unwrap();
        let (pcm, _) = rt
            .render_engine(engine, 880, |address, output| {
                let offset = (address - AUDIO) as usize;
                output.copy_from_slice(&quad[offset..offset + output.len()]);
                Ok(())
            })
            .unwrap();
        for (frame, cursor) in pcm.as_chunks::<2>().0.iter().zip((64..208).chain(128..864)) {
            let source: [f32; 4] = std::array::from_fn(|channel| {
                let offset = ((512 + cursor) * 6 + channel) * 4;
                f32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap())
            });
            let left = source[0] + gain * source[2];
            let right = source[1] + gain * source[3];
            let expected = if master_channels == 1 {
                [(left + right) * 0.5; 2]
            } else {
                [left, right]
            };
            for channel in 0..2 {
                assert!(
                    (frame[channel] - expected[channel]).abs() < 4e-7,
                    "master channels {master_channels} frame {cursor}"
                );
            }
        }
    }
}

#[test]
fn voice_refuses_nonzero_raw_trim_transactionally() {
    // Inject a nonzero start trim into the first synthetic mono frame's
    // explicit trim field. The codec frame length grows by 12 bits.
    let mut bits: Vec<_> = MONO
        .iter()
        .flat_map(|byte| (0..8).map(move |shift| (byte >> (7 - shift)) & 1))
        .collect();
    let length = bits[32..47]
        .iter()
        .fold(0u16, |acc, &bit| acc * 2 + u16::from(bit));
    let trim_position = 32 + 15 + 2 + 8;
    assert_eq!(bits[trim_position], 0);
    bits[trim_position] = 1;
    bits.splice(
        trim_position + 1..trim_position + 1,
        [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0],
    );
    bits.truncate(2048 * 8);
    for (index, bit) in bits[32..47].iter_mut().enumerate() {
        *bit = ((length + 12) >> (14 - index) & 1) as u8;
    }
    let packet: Vec<_> = bits
        .as_chunks::<8>()
        .0
        .iter()
        .map(|byte| byte.iter().fold(0u8, |acc, bit| acc * 2 + bit))
        .collect();
    let mut reader = xenora_xaudio2::xma::XmaPacketReader::new(packet.len(), 1).unwrap();
    let frame = reader
        .next_frame(0, |offset, output| {
            output.copy_from_slice(&packet[offset..offset + output.len()]);
            Ok(())
        })
        .unwrap()
        .unwrap();
    let mut decoder = xenora_xaudio2::xma_decoder::XmaDecoder::new(1, 48_000).unwrap();
    decoder.decode_frame(&frame).unwrap();
    assert_eq!(decoder.last_trim(), (1, 0));

    let (mut rt, engine, voice) = voice();
    rt.submit_source_buffer(voice, &desc(4), 0).unwrap();
    rt.start(voice, 0, 0).unwrap();
    let before = rt.state(voice, 0).unwrap();
    assert!(matches!(
        rt.render_engine(engine, 1, |_, output| {
            output.copy_from_slice(&packet);
            Ok(())
        }),
        Err(Error::NotImplemented(_))
    ));
    assert_eq!(rt.state(voice, 0).unwrap(), before);
}

#[test]
fn packet_continuation_across_guest_fragments_and_fault_context() {
    let data = include_bytes!("xma_vectors/fragment-crossing.xma");
    assert_eq!(data.len(), 4096);
    let (mut rt, engine, voice) = configured_voice(1, 2048, 2);
    let mut first = desc(0x81);
    first.play_length = 1024;
    let mut second = desc(0x82);
    second.audio_data = AUDIO + 0x10000;
    rt.submit_source_buffer(voice, &first, 0).unwrap();
    rt.start(voice, 0, 0).unwrap();
    rt.submit_source_buffer(voice, &second, 0).unwrap();
    let before = rt.state(voice, 0).unwrap();
    assert_eq!(before.buffers_queued, 2);
    let failure = rt
        .render_engine_segment_unclipped(engine, 1, |address, out| {
            if address == first.audio_data {
                out.copy_from_slice(&data[..2048]);
                Ok(())
            } else {
                Err(Error::Pointer("test second fragment is unreadable"))
            }
        })
        .unwrap_err();
    assert_eq!(failure.context, second.context);
    assert_eq!(failure.voice, Some(voice));
    assert!(matches!(failure.error, Error::Pointer(_)));
    assert_eq!(rt.state(voice, 0).unwrap(), before);
    let (pcm, _) = rt
        .render_engine(engine, 1024, |address, out| {
            let offset = if address == first.audio_data {
                0
            } else {
                assert_eq!(address, second.audio_data);
                2048
            };
            out.copy_from_slice(&data[offset..offset + 2048]);
            Ok(())
        })
        .unwrap();
    for (cursor, stereo) in pcm.as_chunks::<2>().0.iter().enumerate() {
        let reference = expected(cursor);
        assert!((stereo[0] - reference).abs() < 2e-7);
        assert!((stereo[1] - reference).abs() < 2e-7);
    }
    assert_eq!(rt.state(voice, 0).unwrap().samples_played, 1024);
    assert_eq!(rt.state(voice, 0).unwrap().buffers_queued, 0);
}

#[test]
fn xma_infinite_loop_exits_at_exact_cursor_without_decoder_reset() {
    use xenora_xaudio2::consts::XAUDIO2_LOOP_INFINITE;
    let (mut rt, engine, voice) = voice();
    let mut looped = desc(0x88);
    looped.play_length = 1024;
    looped.loop_begin = 128;
    looped.loop_length = 128;
    looped.loop_count = XAUDIO2_LOOP_INFINITE;
    rt.submit_source_buffer(voice, &looped, 0).unwrap();
    rt.start(voice, 0, 0).unwrap();
    let (pcm, events) = rt.render_engine(engine, 800, read).unwrap();
    let expected_coordinates = (0..256).chain((128..256).cycle().take(544));
    for (stereo, cursor) in pcm.as_chunks::<2>().0.iter().zip(expected_coordinates) {
        let reference = expected(cursor);
        assert!((stereo[0] - reference).abs() < 2e-7);
        assert!((stereo[1] - reference).abs() < 2e-7);
    }
    assert_eq!(
        events
            .iter()
            .filter(|(_, event)| matches!(event, ProcessingEvent::Playback(Event::LoopEnd { .. })))
            .count(),
        5
    );
    let expected_loop = include_bytes!("xma_vectors/loop-infinite.f32")
        .as_chunks::<4>()
        .0;
    assert_eq!(pcm.len(), expected_loop.len() * 2);
    for (stereo, expected) in pcm.as_chunks::<2>().0.iter().zip(expected_loop) {
        let expected = f32::from_le_bytes(*expected);
        assert!((stereo[0] - expected).abs() < 2e-7);
        assert!((stereo[1] - expected).abs() < 2e-7);
    }
    assert_eq!(rt.state(voice, 0).unwrap().samples_played, 800);
    rt.exit_loop(voice, 0).unwrap();
    let (pcm, events) = rt.render_engine(engine, 864, read).unwrap();
    for (stereo, cursor) in pcm.as_chunks::<2>().0.iter().zip(160..1024) {
        let reference = expected(cursor);
        assert!((stereo[0] - reference).abs() < 2e-7);
        assert!((stereo[1] - reference).abs() < 2e-7);
    }
    assert!(events.contains(&(
        voice,
        ProcessingEvent::Playback(Event::BufferEnd { context: 0x88 })
    )));
    assert_eq!(rt.state(voice, 0).unwrap().samples_played, 1664);
    assert_eq!(rt.state(voice, 0).unwrap().buffers_queued, 0);
}

#[test]
fn memoryless_clock_cannot_retire_xma_and_fragment_ranges_are_independent() {
    let (mut rt, engine, voice) = configured_voice(1, 2048, 2);
    let mut first = desc(7);
    first.audio_data = u64::MAX - 2048;
    let second = desc(8);
    rt.submit_source_buffer(voice, &first, 0).unwrap();
    rt.submit_source_buffer(voice, &second, 0).unwrap();
    rt.start(voice, 0, 0).unwrap();
    let before = rt.state(voice, 0).unwrap();
    assert_eq!(before.buffers_queued, 2);
    assert_eq!(rt.diagnostics().queued_bytes, 4096);
    assert!(matches!(rt.consume(voice, 880), Err(Error::InvalidCall(_))));
    assert!(matches!(
        rt.advance_engine_clock(engine),
        Err(Error::InvalidCall(_))
    ));
    assert_eq!(rt.state(voice, 0).unwrap(), before);
}

#[test]
fn compressed_audio_follows_spatial_matrix_resampling_filter_submix_and_dsp() {
    use xenora_xaudio2::consts::XAUDIO2_VOICE_USEFILTER;
    use xenora_xaudio2::x3daudio::{
        DspSettings, Emitter, Instance, Listener, Vector, calculate, calculate_flags,
    };
    use xenora_xaudio2::{
        EchoParameters, EffectDescriptor, EffectKind, FilterParameters, FilterType, SampleFormat,
        Xma2Format,
    };
    let front = Vector {
        x: 0.,
        y: 0.,
        z: 1.,
    };
    let top = Vector {
        x: 0.,
        y: 1.,
        z: 0.,
    };
    let listener = Listener {
        orient_front: front,
        orient_top: top,
        position: Vector::default(),
        velocity: Vector::default(),
        cone: None,
    };
    let emitter = Emitter {
        cone: None,
        orient_front: front,
        orient_top: top,
        position: Vector {
            x: 0.3,
            y: 0.,
            z: 0.7,
        },
        velocity: Vector::default(),
        inner_radius: 0.,
        inner_radius_angle: 0.,
        channel_count: 1,
        channel_radius: 0.,
        channel_azimuths: None,
        volume_curve: None,
        lfe_curve: None,
        lpf_direct_curve: None,
        lpf_reverb_curve: None,
        reverb_curve: None,
        curve_distance_scaler: 1.,
        doppler_scaler: 1.,
    };
    let mut matrix = [0.; 2];
    let mut settings = DspSettings {
        matrix: Some(&mut matrix),
        delays: None,
        src_channel_count: 1,
        dst_channel_count: 2,
        lpf_direct_coefficient: 0.,
        lpf_reverb_coefficient: 0.,
        reverb_level: 0.,
        doppler_factor: 1.,
        emitter_to_listener_angle: 0.,
        emitter_to_listener_distance: 0.,
        emitter_velocity_component: 0.,
        listener_velocity_component: 0.,
    };
    calculate(
        &Instance::new(3, 343.5).unwrap(),
        &listener,
        &emitter,
        calculate_flags::MATRIX,
        &mut settings,
    )
    .unwrap();
    let run = |format: WaveFormat, payload: &[u8]| {
        let mut rt = Runtime::new();
        let engine = rt.create_engine(0, 1).unwrap();
        rt.create_mastering_voice(engine, 2, 48_000, 0, 0, 0, 6)
            .unwrap();
        let submix = rt.create_submix_voice(engine, 2, 48_000, 0, 0).unwrap();
        let voice = rt
            .create_source_voice(engine, &format, XAUDIO2_VOICE_USEFILTER, 2., 0, 0, 0)
            .unwrap();
        rt.set_output_voices(voice, Some(&[submix])).unwrap();
        rt.set_output_matrix(voice, Some(submix), 1, 2, &matrix, 0)
            .unwrap();
        rt.set_frequency_ratio(voice, 0.75, 0).unwrap();
        rt.set_volume(voice, 0.7, 0).unwrap();
        rt.set_filter_parameters(
            voice,
            FilterParameters {
                filter_type: FilterType::LowPass,
                frequency: 0.35,
                one_over_q: 0.9,
            },
            0,
        )
        .unwrap();
        let echo = rt.create_effect(EffectKind::FxEcho).unwrap();
        rt.set_effect_chain(
            submix,
            Some(&[EffectDescriptor {
                effect: echo,
                initial_state: true,
                output_channels: 2,
            }]),
        )
        .unwrap();
        rt.set_echo_parameters(
            submix,
            0,
            &EchoParameters {
                wet_dry_mix: 0.4,
                feedback: 0.2,
                delay: 1.0,
            },
            0,
        )
        .unwrap();
        let mut buffer = desc(9);
        buffer.audio_bytes = payload.len() as u32;
        buffer.play_length = 1024;
        rt.submit_source_buffer(voice, &buffer, 0).unwrap();
        rt.start(voice, 0, 0).unwrap();
        let (pcm, _) = rt
            .render_engine(engine, 1536, |address, out| {
                let offset = (address - AUDIO) as usize;
                out.copy_from_slice(&payload[offset..offset + out.len()]);
                Ok(())
            })
            .unwrap();
        assert_eq!(rt.state(voice, 0).unwrap().samples_played, 1024);
        pcm
    };
    let compressed = WaveFormat {
        format: SampleFormat::Xma2(Xma2Format {
            streams: 1,
            channel_mask: 4,
            samples_encoded: 1536,
            bytes_per_block: 2048,
            play_begin: 0,
            play_length: 1024,
            loop_begin: 0,
            loop_length: 0,
            loop_count: 0,
            encoder_version: 4,
            block_count: 1,
        }),
        channels: 1,
        sample_rate: 48_000,
        block_align: 2,
    };
    let linear = WaveFormat {
        format: SampleFormat::Float32,
        channels: 1,
        sample_rate: 48_000,
        block_align: 4,
    };
    let output = run(compressed, MONO);
    let reference = run(linear, &RAW[512 * 4..1536 * 4]);
    assert_eq!(output.len(), reference.len());
    assert!(reference.iter().any(|sample| sample.abs() > 0.001));
    for (&actual, &expected) in output.iter().zip(&reference) {
        assert!((actual - expected).abs() < 2e-6, "{actual} vs {expected}");
    }
}

#[test]
fn pending_explicit_region_counts_its_own_duration_in_pass_start() {
    let (mut rt, engine, voice) = configured_voice(1, 4096, 1);
    rt.start(voice, 0, 0).unwrap();
    let mut first = desc(23);
    first.play_length = 128;
    rt.submit_source_buffer(voice, &first, 0).unwrap();
    // 2 KiB completes the short explicit extent. The remaining 352
    // samples require one additional 4 KiB nominal extent.
    assert_eq!(
        rt.engine_pass_starts(engine).unwrap(),
        [(voice, ProcessingEvent::PassStart(6144))]
    );
}
