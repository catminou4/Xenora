// SPDX-License-Identifier: GPL-3.0-or-later

//! Real-stream checks of the Ogg Vorbis decoder.
//!
//! The test reads Ogg Vorbis files named in `XENORA_VORBIS_FILES` (a colon
//! separated list of files and directories). Each file is decoded with this
//! crate and, when a sibling `.wav` file of the same stem exists, compared with
//! it sample for sample.
//!
//! The reference WAVE files come from an independent decoder, never from this
//! crate: `oggenc` (the Xiph encoder, built around libvorbis) writes the stream
//! and `oggdec` (libvorbis) writes the reference PCM up to six channels. Above
//! six channels use `ogg123 -d wav` from the same package instead: version
//! 1.4.3 of `oggdec` writes a corrupt multichannel WAVE, with full-scale peaks
//! and content that matches no source channel. The fixtures stay outside the
//! repository because they need those tools to be regenerated; the container
//! and numeric vectors that need no external tool are committed in
//! `tests/vectors/vorbis.txt`.

use std::fs;
use std::path::PathBuf;

use xenora_audio_codecs::ogg::page_crc;
use xenora_audio_codecs::vorbis::VorbisDecoder;

/// A decoded WAVE file.
struct Wave {
    samples: Vec<i16>,
    channels: usize,
    rate: u32,
}

/// Read a 16-bit or 32-bit float WAVE file with a plain or extensible header.
fn read_wave(bytes: &[u8]) -> Option<Wave> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    let mut channels = 0usize;
    let mut rate = 0u32;
    let mut bits = 0u16;
    let mut kind = 0u16;
    let mut data: Option<&[u8]> = None;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        let body = bytes.get(offset + 8..offset + 8 + size)?;
        match id {
            b"fmt " => {
                kind = u16::from_le_bytes(body.get(0..2)?.try_into().ok()?);
                channels = u16::from_le_bytes(body.get(2..4)?.try_into().ok()?) as usize;
                rate = u32::from_le_bytes(body.get(4..8)?.try_into().ok()?);
                bits = u16::from_le_bytes(body.get(14..16)?.try_into().ok()?);
            }
            b"data" => data = Some(body),
            _ => {}
        }
        offset += 8 + size + (size & 1);
    }
    let data = data?;
    let mut samples = Vec::new();
    if kind == 3 || bits == 32 {
        for chunk in data.as_chunks::<4>().0 {
            let value = f32::from_le_bytes(*chunk);
            samples.push((value * 32768.0).round().clamp(-32768.0, 32767.0) as i16);
        }
    } else if bits == 16 {
        for chunk in data.as_chunks::<2>().0 {
            samples.push(i16::from_le_bytes(*chunk));
        }
    } else {
        return None;
    }
    Some(Wave {
        samples,
        channels,
        rate,
    })
}

/// Collect the files named by an environment variable.
fn fixture_paths(variable: &str) -> Option<Vec<PathBuf>> {
    let value = std::env::var_os(variable)?;
    let mut files = Vec::new();
    for part in std::env::split_paths(&value) {
        if part.is_dir() {
            let entries = fs::read_dir(&part).ok()?;
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|extension| extension == "ogg") {
                    files.push(path);
                }
            }
        } else {
            files.push(part);
        }
    }
    files.sort();
    Some(files)
}

#[test]
fn real_streams_match_an_independent_decoder() {
    let Some(files) = fixture_paths("XENORA_VORBIS_FILES") else {
        eprintln!("skipped: set XENORA_VORBIS_FILES to Ogg files or directories");
        return;
    };
    assert!(!files.is_empty(), "no Ogg Vorbis file was found");
    let mut compared = 0usize;
    for path in &files {
        let bytes = fs::read(path).expect("read the Ogg file");
        let mut decoder = VorbisDecoder::new();
        decoder.push(&bytes);
        let samples = decoder.decode_all().expect("decode the Ogg stream");
        let info = decoder.info().expect("read the Vorbis headers").clone();
        let frames = samples.len() / info.channels;
        println!(
            "{}: {} Hz, {} channels, {frames} frames",
            path.display(),
            info.sample_rate,
            info.channels
        );
        assert!(
            !samples.is_empty(),
            "{} produced no samples",
            path.display()
        );
        let reference_path = path.with_extension("wav");
        if reference_path == *path || !reference_path.exists() {
            continue;
        }
        let reference = read_wave(&fs::read(&reference_path).expect("read the reference"))
            .expect("parse the reference WAVE file");
        assert_eq!(
            reference.channels,
            info.channels,
            "channel count of {}",
            path.display()
        );
        assert_eq!(
            reference.rate,
            info.sample_rate,
            "sample rate of {}",
            path.display()
        );
        assert_eq!(
            reference.samples.len(),
            samples.len(),
            "sample count of {}",
            path.display()
        );
        // The stream carries channels in the order of Vorbis I mapping type 0
        // (section 4.3.9), while a WAVE file holds the speaker order of the
        // format. For more than two channels match each decoded channel with
        // the reference channel that carries the same signal.
        let channels = info.channels;
        let frames = samples.len() / channels;
        let reference_frames = reference.samples.len() / channels;
        let mut order = Vec::with_capacity(channels);
        let mut used = vec![false; channels];
        for a in 0..channels {
            let mut best = (0usize, f64::MIN);
            for b in 0..channels {
                if used[b] {
                    continue;
                }
                let mut dot = 0f64;
                let mut na = 0f64;
                let mut nb = 0f64;
                for frame in 0..frames.min(reference_frames) {
                    let x = f64::from(samples[frame * channels + a]);
                    let y = f64::from(reference.samples[frame * channels + b]);
                    dot += x * y;
                    na += x * x;
                    nb += y * y;
                }
                let value = dot / (na.sqrt() * nb.sqrt()).max(1e-9);
                if value > best.1 {
                    best = (b, value);
                }
            }
            assert!(
                best.1 > 0.999,
                "channel {a} of {} matches no reference channel ({:.3})",
                path.display(),
                best.1
            );
            used[best.0] = true;
            order.push(best.0);
        }
        let mut peak = 0i32;
        let mut total = 0f64;
        for frame in 0..frames.min(reference_frames) {
            for (a, &b) in order.iter().enumerate() {
                let ours = samples[frame * channels + a];
                let theirs = reference.samples[frame * channels + b];
                let difference = i32::from(ours) - i32::from(theirs);
                peak = peak.max(difference.abs());
                total += f64::from(difference) * f64::from(difference);
            }
        }
        let rms = (total / (frames.min(reference_frames) * channels).max(1) as f64).sqrt();
        println!("  peak difference {peak}, rms difference {rms:.3}, order {order:?}");
        assert!(
            peak <= 2,
            "{} differs from the reference by {peak} at the peak",
            path.display()
        );
        assert!(rms < 0.2, "{} differs by {rms:.3} rms", path.display());
        if order.iter().enumerate().any(|(a, &b)| a != b) {
            println!("  channel order of the reference WAVE is {order:?}");
        }
        compared += 1;
    }
    println!("compared {compared} of {} streams", files.len());
    assert!(
        compared > 0,
        "no reference WAVE file was found next to the streams"
    );
}

/// Build one complete RFC 3533 page around one packet.
fn ogg_page(header_type: u8, granule: u64, serial: u32, sequence: u32, packet: &[u8]) -> Vec<u8> {
    let mut lacing = Vec::new();
    let mut offset = 0usize;
    loop {
        let end = (offset + 255).min(packet.len());
        let length = end - offset;
        lacing.push(length as u8);
        if length < 255 {
            break;
        }
        if end == packet.len() {
            lacing.push(0);
            break;
        }
        offset = end;
    }
    let mut page = Vec::new();
    page.extend_from_slice(b"OggS");
    page.push(0);
    page.push(header_type);
    page.extend_from_slice(&granule.to_le_bytes());
    page.extend_from_slice(&serial.to_le_bytes());
    page.extend_from_slice(&sequence.to_le_bytes());
    page.extend_from_slice(&[0; 4]);
    page.push(lacing.len() as u8);
    page.extend_from_slice(&lacing);
    page.extend_from_slice(packet);
    let crc = page_crc(&page);
    page[22..26].copy_from_slice(&crc.to_le_bytes());
    page
}

#[test]
fn chained_logical_streams_decode_in_order() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors");
    let bytes = fs::read(root.join("vorbis_chain.ogg")).expect("read the chained Ogg vector");
    let text = fs::read_to_string(root.join("vorbis_chain.txt"))
        .expect("read the chained Ogg expectation");
    let mut links = Vec::new();
    let mut expected = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        match fields.first().copied() {
            Some("link") => {
                assert_eq!(fields.len(), 4, "link line {line}");
                links.push((
                    fields[1].parse::<u32>().expect("link rate"),
                    fields[2].parse::<usize>().expect("link channels"),
                    fields[3].parse::<usize>().expect("link frames"),
                ));
            }
            Some("pcm") => {
                assert_eq!(
                    fields[1].parse::<usize>().expect("pcm count"),
                    fields.len() - 2
                );
                expected = fields[2..]
                    .iter()
                    .map(|sample| sample.parse::<i16>().expect("pcm sample"))
                    .collect();
            }
            _ => {}
        }
    }
    assert_eq!(links.len(), 2, "the vector must hold two links");
    let mut decoder = VorbisDecoder::new();
    decoder.push(&bytes);
    let samples = decoder.decode_all().expect("decode the chained stream");
    let infos = decoder.chain_infos();
    assert_eq!(infos.len(), 2, "two logical streams must be reported");
    for (info, &(rate, channels, _)) in infos.iter().zip(&links) {
        assert_eq!(info.sample_rate, rate);
        assert_eq!(info.channels, channels);
    }
    let frames: Vec<u64> = links.iter().map(|&(_, _, frames)| frames as u64).collect();
    assert_eq!(decoder.chain_frames(), frames.as_slice());
    assert_eq!(samples, expected);
    assert!(decoder.is_finished());
}

#[test]
fn a_continued_page_without_a_packet_is_refused() {
    let mut bytes = ogg_page(0x02, 0, 7, 0, b"header");
    bytes.extend_from_slice(&ogg_page(0x01, 0, 7, 1, b"tail"));
    let mut decoder = VorbisDecoder::new();
    decoder.push(&bytes);
    assert!(decoder.decode_all().is_err());
}

#[test]
fn a_serial_change_without_a_bos_page_is_refused() {
    let mut bytes = ogg_page(0x02, 0, 7, 0, b"header");
    bytes.extend_from_slice(&ogg_page(0x04, 0, 7, 1, b"end"));
    bytes.extend_from_slice(&ogg_page(0x00, 0, 8, 0, b"next"));
    let mut decoder = VorbisDecoder::new();
    decoder.push(&bytes);
    assert!(decoder.decode_all().is_err());
}

#[test]
fn a_second_bos_before_eos_is_refused() {
    let mut bytes = ogg_page(0x02, 0, 7, 0, b"header");
    bytes.extend_from_slice(&ogg_page(0x02, 0, 8, 0, b"header"));
    let mut decoder = VorbisDecoder::new();
    decoder.push(&bytes);
    assert!(decoder.decode_all().is_err());
}

#[test]
fn a_sequence_gap_is_refused() {
    let mut bytes = ogg_page(0x02, 0, 7, 0, b"header");
    bytes.extend_from_slice(&ogg_page(0x00, 0, 7, 2, b"next"));
    let mut decoder = VorbisDecoder::new();
    decoder.push(&bytes);
    assert!(decoder.decode_all().is_err());
}

#[test]
fn a_broken_stream_is_refused_without_a_panic() {
    let mut decoder = VorbisDecoder::new();
    decoder.push(b"not an Ogg stream at all, just thirty-nine bytes of noise");
    assert!(decoder.decode_all().is_err());
    let mut decoder = VorbisDecoder::new();
    // A well-formed capture pattern with a wrong CRC.
    let mut page = Vec::new();
    page.extend_from_slice(b"OggS");
    page.extend_from_slice(&[0, 2, 0, 0, 0, 0, 0, 0, 0, 0]);
    page.extend_from_slice(&[0, 0, 0, 0]);
    page.extend_from_slice(&[0, 0, 0, 0]);
    page.extend_from_slice(&[0, 0, 0, 0]);
    page.push(0);
    decoder.push(&page);
    assert!(decoder.decode_all().is_err());
}
