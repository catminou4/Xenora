// SPDX-License-Identifier: GPL-3.0-or-later

//! FLAC decoder tests against the independent RFC 9639 oracle in
//! `flac_oracle.py`.
//!
//! The oracle builds every stream and computes the expected PCM in Python from
//! the RFC rules. It never runs the Rust decoder. These tests require
//! `python3`.

use xenora_audio_codecs::flac::{FlacDecoder, FlacError, MetadataBlock};

#[derive(Debug)]
struct Case {
    name: String,
    stream: Vec<u8>,
    channels: u8,
    bits: u8,
    rate: u32,
    total: u64,
    expected: Option<Vec<i32>>,
    corrupt: Option<String>,
    extra: Vec<(String, String)>,
}

fn oracle() -> Vec<Case> {
    let output = std::process::Command::new("python3")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/flac_oracle.py"))
        .arg("streams")
        .output()
        .expect("python3 must be available to run the independent oracle");
    assert!(
        output.status.success(),
        "the FLAC oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).expect("the oracle prints UTF-8");
    parse_cases(&text)
}

fn parse_cases(text: &str) -> Vec<Case> {
    let mut cases: Vec<Case> = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        let (key, value) = line
            .split_once(' ')
            .unwrap_or_else(|| panic!("unexpected oracle line: {line}"));
        if key == "case" {
            cases.push(Case {
                name: value.to_string(),
                stream: Vec::new(),
                channels: 0,
                bits: 0,
                rate: 0,
                total: 0,
                expected: None,
                corrupt: None,
                extra: Vec::new(),
            });
            continue;
        }
        let case = cases.last_mut().expect("a case line must come first");
        match key {
            "stream" => case.stream = parse_hex(value),
            "channels" => case.channels = value.parse().unwrap(),
            "bits" => case.bits = value.parse().unwrap(),
            "rate" => case.rate = value.parse().unwrap(),
            "total" => case.total = value.parse().unwrap(),
            "expect" => {
                case.expected = Some(
                    value
                        .split(',')
                        .map(|sample| sample.parse::<i32>().unwrap())
                        .collect(),
                );
            }
            "corrupt" => case.corrupt = Some(value.to_string()),
            "meta" | "vendor" | "picture-data" | "tracks" => {
                case.extra.push((key.to_string(), value.to_string()));
            }
            other => panic!("unexpected oracle key {other}"),
        }
    }
    cases
}

fn parse_hex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2), "hex text has an odd length");
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex byte"))
        .collect()
}

/// Decode one complete stream in a single push and return the PCM and block
/// sizes.
fn decode_whole(case: &Case) -> (Vec<i32>, Vec<u32>) {
    let mut decoder = FlacDecoder::new();
    decoder.push(&case.stream);
    let mut pcm = Vec::new();
    let mut blocks = Vec::new();
    loop {
        let block = match decoder.decode_next() {
            Ok(Some(info)) => Some(info.block_size),
            Ok(None) => None,
            Err(error) => panic!("case {} failed to decode: {error}", case.name),
        };
        match block {
            Some(block) => {
                blocks.push(block);
                pcm.extend_from_slice(decoder.samples());
            }
            None => break,
        }
    }
    decoder.finish().unwrap_or_else(|error| {
        panic!("case {} ended incomplete: {error}", case.name);
    });
    (pcm, blocks)
}

#[test]
fn flac_streams_match_the_independent_oracle() {
    let cases = oracle();
    let mut checked = 0;
    for case in cases.iter().filter(|case| case.expected.is_some()) {
        let (pcm, blocks) = decode_whole(case);
        let expected = case.expected.as_ref().unwrap();
        assert_eq!(
            pcm,
            *expected,
            "case {} differs from the oracle at sample {}",
            case.name,
            pcm.iter()
                .zip(expected)
                .position(|(left, right)| left != right)
                .unwrap_or(0)
        );
        assert_eq!(
            blocks.iter().map(|block| u64::from(*block)).sum::<u64>(),
            case.total,
            "case {} decoded the wrong sample count",
            case.name
        );

        let mut decoder = FlacDecoder::new();
        decoder.push(&case.stream);
        while decoder.decode_next().unwrap().is_some() {}
        let info = decoder.stream_info().expect("streaminfo");
        assert_eq!(info.channels, case.channels, "case {}", case.name);
        assert_eq!(info.bits_per_sample, case.bits, "case {}", case.name);
        assert_eq!(info.sample_rate, case.rate, "case {}", case.name);
        assert_eq!(info.total_samples, case.total, "case {}", case.name);
        assert_eq!(decoder.samples_decoded(), case.total, "case {}", case.name);
        checked += 1;
    }
    assert_eq!(checked, 29, "the oracle produced an unexpected case count");
}

#[test]
fn flac_chunked_feeds_match_one_shot_decoding() {
    let cases = oracle();
    let mut checked = 0;
    for case in cases.iter().filter(|case| case.expected.is_some()) {
        let (whole, whole_blocks) = decode_whole(case);
        let mut decoder = FlacDecoder::new();
        let mut pcm = Vec::new();
        let mut blocks = Vec::new();
        for byte in &case.stream {
            decoder.push(std::slice::from_ref(byte));
            loop {
                let block = match decoder.decode_next() {
                    Ok(Some(info)) => Some(info.block_size),
                    Ok(None) => None,
                    Err(error) => panic!("case {} failed when chunked: {error}", case.name),
                };
                match block {
                    Some(block) => {
                        blocks.push(block);
                        pcm.extend_from_slice(decoder.samples());
                    }
                    None => break,
                }
            }
        }
        decoder.finish().unwrap_or_else(|error| {
            panic!("case {} ended incomplete when chunked: {error}", case.name);
        });
        assert_eq!(blocks, whole_blocks, "case {} frame boundaries", case.name);
        assert_eq!(pcm, whole, "case {} chunked PCM", case.name);
        assert_eq!(pcm, *case.expected.as_ref().unwrap(), "case {}", case.name);
        checked += 1;
    }
    assert_eq!(checked, 29);
}

#[test]
fn flac_corrupt_streams_report_errors() {
    let cases = oracle();
    let mut checked = 0;
    for case in cases.iter().filter(|case| case.corrupt.is_some()) {
        let mut decoder = FlacDecoder::new();
        decoder.push(&case.stream);
        let mut error = None;
        let mut frames = 0;
        loop {
            match decoder.decode_next() {
                Ok(Some(_)) => frames += 1,
                Ok(None) => break,
                Err(failure) => {
                    error = Some(failure);
                    break;
                }
            }
        }
        if error.is_none() {
            error = decoder.finish().err();
        }
        let error = error.unwrap_or_else(|| {
            panic!(
                "case {} decoded {frames} frames without reporting its {}",
                case.name,
                case.corrupt.as_deref().unwrap()
            )
        });
        if case.corrupt.as_deref() == Some("truncated") {
            assert_eq!(error, FlacError::Truncated, "case {}", case.name);
        } else {
            assert!(
                matches!(error, FlacError::Format(_)),
                "case {} reported {error}",
                case.name
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 5, "the oracle produced an unexpected corrupt set");
}

fn block_kind(block: &MetadataBlock) -> u8 {
    match block {
        MetadataBlock::StreamInfo(_) => 0,
        MetadataBlock::Padding { .. } => 1,
        MetadataBlock::Application { .. } => 2,
        MetadataBlock::SeekTable(_) => 3,
        MetadataBlock::VorbisComment(_) => 4,
        MetadataBlock::CueSheet(_) => 5,
        MetadataBlock::Picture(_) => 6,
        MetadataBlock::Unknown { kind, .. } => *kind,
    }
}

#[test]
fn flac_metadata_blocks_are_parsed() {
    let cases = oracle();
    let case = cases
        .iter()
        .find(|case| case.name == "metadata-blocks")
        .expect("the metadata case");
    let mut decoder = FlacDecoder::new();
    decoder.push(&case.stream);
    while decoder.decode_next().unwrap().is_some() {}
    let kinds: Vec<u8> = decoder.metadata().iter().map(block_kind).collect();
    assert_eq!(kinds, vec![0, 1, 2, 3, 4, 5, 6, 42]);

    let blocks = decoder.metadata();
    let MetadataBlock::Padding { length } = blocks[1] else {
        panic!("the second block must be padding");
    };
    assert_eq!(length, 16);
    let MetadataBlock::Application { id, data } = &blocks[2] else {
        panic!("the third block must be an application block");
    };
    assert_eq!(*id, *b"XENO");
    assert_eq!(data, b"\x01\x02");
    let MetadataBlock::SeekTable(points) = &blocks[3] else {
        panic!("the fourth block must be a seek table");
    };
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].frame_samples, 192);
    let MetadataBlock::VorbisComment(comment) = &blocks[4] else {
        panic!("the fifth block must be a Vorbis comment");
    };
    assert_eq!(comment.vendor, "xenora-oracle");
    assert_eq!(comment.fields, ["TITLE=oracle", "ARTIST=none"]);
    let MetadataBlock::CueSheet(cue) = &blocks[5] else {
        panic!("the sixth block must be a cuesheet");
    };
    assert!(cue.is_cd);
    assert_eq!(cue.lead_in, 88_200);
    assert_eq!(cue.tracks.len(), 2);
    assert_eq!(cue.tracks[0].number, 1);
    assert_eq!(cue.tracks[0].indices.len(), 1);
    assert_eq!(cue.tracks[1].number, 170);
    assert!(cue.tracks[1].indices.is_empty());
    let MetadataBlock::Picture(picture) = &blocks[6] else {
        panic!("the seventh block must be a picture");
    };
    assert_eq!(picture.mime, "image/png");
    assert_eq!(picture.description, "cover");
    assert_eq!(picture.data_length, 7);
    let MetadataBlock::Unknown { kind, length } = &blocks[7] else {
        panic!("the last block must be a reserved block");
    };
    assert_eq!((*kind, *length), (42, 3));

    for (key, value) in &case.extra {
        match key.as_str() {
            "vendor" => assert_eq!(value, "xenora-oracle"),
            "picture-data" => assert_eq!(picture.data_length.to_string(), *value),
            "tracks" => assert_eq!(cue.tracks.len().to_string(), *value),
            _ => {}
        }
    }
}

#[test]
fn flac_decoder_refuses_a_foreign_marker() {
    let mut decoder = FlacDecoder::new();
    decoder.push(b"OggS and more bytes");
    assert!(matches!(decoder.decode_next(), Err(FlacError::Format(_))));
    let mut decoder = FlacDecoder::new();
    decoder.push(b"fLa");
    assert!(matches!(decoder.decode_next(), Ok(None)));
    decoder.push(b"C");
    assert!(matches!(decoder.decode_next(), Ok(None)));
    assert_eq!(decoder.finish(), Err(FlacError::Truncated));
}

#[test]
fn flac_decoder_reset_reuses_the_instance() {
    let cases = oracle();
    let case = cases
        .iter()
        .find(|case| case.name == "constant-mono-8-bit")
        .expect("the constant case");
    let mut decoder = FlacDecoder::new();
    decoder.push(&case.stream);
    while decoder.decode_next().unwrap().is_some() {}
    assert!(!decoder.samples().is_empty());
    decoder.reset();
    assert!(decoder.samples().is_empty());
    assert_eq!(decoder.frames_decoded(), 0);
    assert_eq!(decoder.stream_info(), None);
    decoder.push(&case.stream);
    while decoder.decode_next().unwrap().is_some() {}
    assert_eq!(decoder.samples_decoded(), case.total);
}
