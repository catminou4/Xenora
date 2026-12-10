// SPDX-License-Identifier: GPL-3.0-or-later

//! Comparisons against the independent Python oracle in `codecs_oracle.py`.
//!
//! These tests require `python3`. The oracle recomputes every expectation in
//! Python from the published tables; it never calls the Rust codecs.

use xenora_audio_codecs::adpcm::{MS_STANDARD_COEFFICIENTS, decode_ima_block, decode_ms_block};
use xenora_audio_codecs::g711::{decode_alaw, decode_mulaw, encode_alaw, encode_mulaw};
use xenora_audio_codecs::pcm::{SampleEncoding, decode_sample, encode_sample};
use xenora_audio_codecs::resample::Resampler;

fn oracle(mode: &str) -> String {
    let output = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/codecs_oracle.py"
        ))
        .arg(mode)
        .output()
        .expect("python3 must be available to run the independent oracle");
    assert!(
        output.status.success(),
        "the oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("the oracle prints UTF-8")
}

fn parse_hex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2), "hex text has an odd length");
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex byte"))
        .collect()
}

fn parse_samples(text: &str) -> Vec<i16> {
    text.split(',')
        .map(|field| field.parse::<i16>().expect("oracle sample"))
        .collect()
}

#[test]
fn g711_matches_the_independent_tables() {
    let text = oracle("g711");
    let mut decoded = 0;
    let mut encoded = 0;
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields.as_slice() {
            ["D", code, mulaw, alaw] => {
                let code = code.parse::<u8>().unwrap();
                assert_eq!(decode_mulaw(code), mulaw.parse::<i16>().unwrap());
                assert_eq!(decode_alaw(code), alaw.parse::<i16>().unwrap());
                decoded += 1;
            }
            ["E", sample, mulaw, alaw] => {
                let sample = sample.parse::<i16>().unwrap();
                assert_eq!(encode_mulaw(sample), mulaw.parse::<u8>().unwrap());
                assert_eq!(encode_alaw(sample), alaw.parse::<u8>().unwrap());
                encoded += 1;
            }
            _ => panic!("unexpected oracle line: {line}"),
        }
    }
    assert_eq!(decoded, 256, "the oracle must cover every G.711 code");
    assert_eq!(encoded, 65_536, "the oracle must cover every 16-bit input");
}

#[test]
fn linear_pcm_matches_the_oracle() {
    let text = oracle("pcm");
    let mut decodes = 0;
    let mut encodes = 0;
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        match fields.as_slice() {
            ["decode", name, raw, value] => {
                let encoding = encoding(name);
                let expected = value.parse::<f32>().unwrap();
                let actual = decode_sample(encoding, &parse_hex(raw)).unwrap();
                assert_eq!(actual, expected, "{name} decode of {raw}");
                decodes += 1;
            }
            ["encode", name, value, raw] => {
                let encoding = encoding(name);
                let sample = value.parse::<f32>().unwrap();
                let mut bytes = [0u8; 4];
                encode_sample(encoding, sample, &mut bytes).unwrap();
                assert_eq!(
                    &bytes[..encoding.bytes()],
                    parse_hex(raw).as_slice(),
                    "{name} encode of {sample}"
                );
                encodes += 1;
            }
            _ => panic!("unexpected oracle line: {line}"),
        }
    }
    assert!(decodes >= 20 && encodes >= 60, "the oracle output shrank");
}

#[test]
fn ima_adpcm_blocks_match_the_oracle() {
    let text = oracle("adpcm");
    let mut checked = 0;
    for block in parse_cases(&text) {
        if !block.name.starts_with("ima") {
            continue;
        }
        let mut decoded = Vec::new();
        decode_ima_block(&block.bytes, block.channels, &mut decoded).unwrap();
        assert_eq!(
            decoded, block.expected,
            "IMA block {} differs from the oracle",
            block.name
        );
        checked += 1;
    }
    assert_eq!(checked, 3, "expected three IMA oracle blocks");
}

#[test]
fn microsoft_adpcm_blocks_match_the_oracle() {
    let text = oracle("adpcm");
    let mut checked = 0;
    for block in parse_cases(&text) {
        if !block.name.starts_with("ms") {
            continue;
        }
        let mut decoded = Vec::new();
        decode_ms_block(
            &block.bytes,
            block.channels,
            &MS_STANDARD_COEFFICIENTS,
            &mut decoded,
        )
        .unwrap();
        assert_eq!(
            decoded, block.expected,
            "Microsoft ADPCM block {} differs from the oracle",
            block.name
        );
        checked += 1;
    }
    assert_eq!(checked, 3, "expected three Microsoft ADPCM oracle blocks");
}

#[test]
fn resampler_matches_the_oracle_positions() {
    let text = oracle("resample");
    let mut cases = 0;
    let mut input = Vec::new();
    let mut source = 0;
    let mut target = 0;
    let mut worst = 0.0f32;
    for line in text.lines() {
        let (key, value) = line.split_once(' ').unwrap();
        match key {
            "case" => {
                let rates: Vec<u32> = value.split(' ').map(|rate| rate.parse().unwrap()).collect();
                source = rates[0];
                target = rates[1];
            }
            "input" => {
                input = value
                    .split(',')
                    .map(|sample| sample.parse::<f32>().unwrap())
                    .collect();
            }
            "expect" => {
                let expected: Vec<f32> = value
                    .split(',')
                    .map(|sample| sample.parse::<f32>().unwrap())
                    .collect();
                let mut resampler = Resampler::new(source, target).unwrap();
                resampler.push(&input).unwrap();
                assert_eq!(
                    resampler.expected_output_frames() as usize,
                    expected.len(),
                    "output length differs at {source} -> {target}"
                );
                let mut output = vec![0.0f32; expected.len()];
                let mut filled = resampler.pull(&mut output);
                filled += resampler.finish(&mut output[filled..]);
                assert_eq!(filled, expected.len(), "the resampler did not drain");
                for (index, (actual, expected)) in output.iter().zip(&expected).enumerate() {
                    let error = (actual - expected).abs();
                    worst = worst.max(error);
                    assert!(
                        error < 1e-4,
                        "{source} -> {target} sample {index}: {actual} vs {expected}"
                    );
                }
                cases += 1;
            }
            _ => panic!("unexpected oracle line: {line}"),
        }
    }
    assert_eq!(cases, 6, "expected six rate pairs");
    println!("largest resampler deviation from the oracle: {worst:e}");
}

fn encoding(name: &str) -> SampleEncoding {
    match name {
        "u8" => SampleEncoding::U8,
        "i16" => SampleEncoding::I16,
        "i24" => SampleEncoding::I24,
        "i32" => SampleEncoding::I32,
        "f32" => SampleEncoding::F32,
        other => panic!("unknown encoding {other}"),
    }
}

struct OracleBlock {
    name: String,
    channels: usize,
    bytes: Vec<u8>,
    expected: Vec<i16>,
}

fn parse_cases(text: &str) -> Vec<OracleBlock> {
    let mut blocks = Vec::new();
    let mut current: Option<OracleBlock> = None;
    for line in text.lines() {
        let (key, value) = line.split_once(' ').unwrap();
        match key {
            "case" => {
                if let Some(block) = current.take() {
                    blocks.push(block);
                }
                current = Some(OracleBlock {
                    name: value.to_string(),
                    channels: 0,
                    bytes: Vec::new(),
                    expected: Vec::new(),
                });
            }
            "channels" => {
                current.as_mut().unwrap().channels = value.parse().unwrap();
            }
            "block" => {
                current.as_mut().unwrap().bytes = parse_hex(value);
            }
            "expect" => {
                current.as_mut().unwrap().expected = parse_samples(value);
            }
            _ => panic!("unexpected oracle line: {line}"),
        }
    }
    if let Some(block) = current.take() {
        blocks.push(block);
    }
    assert_eq!(blocks.len(), 6, "expected six ADPCM oracle blocks");
    blocks
}
