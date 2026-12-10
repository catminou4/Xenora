// SPDX-License-Identifier: GPL-3.0-or-later

//! Checks against vectors that `tests/vorbis_oracle.py` derives on its own.
//!
//! The script uses only the Python standard library and the published
//! documents, so the file `tests/vectors/vorbis.txt` is regenerable without an
//! external tool. Each test below recomputes the same quantity in Rust and
//! compares it with the script's answer.

use super::{build_window, imdct};
use crate::ogg::page_crc;
use crate::vorbis::codebook::Codebook;
use crate::vorbis::floor::{Floor1, Floor1Packet};
use crate::vorbis::floor_table::FLOOR1_INVERSE_DB_TABLE;
use crate::vorbis::floor0::{Floor0, Floor0Packet};

const VECTORS: &str = include_str!("../../tests/vectors/vorbis.txt");

/// Split one line into its directive and its fields.
fn fields(line: &str) -> Option<(&str, Vec<&str>)> {
    let line = line.trim();
    let line = line.strip_prefix("# ")?;
    let mut parts = line.split_whitespace();
    let directive = parts.next()?;
    Some((directive, parts.collect()))
}

fn numbers(text: &str) -> Vec<f64> {
    text.split(',')
        .map(|value| value.parse::<f64>().expect("a number"))
        .collect()
}

#[test]
fn page_crc_matches_the_polynomial() {
    let mut checked = 0;
    for line in VECTORS.lines() {
        let Some(("ogg-crc", parts)) = fields(line) else {
            continue;
        };
        let bytes: Vec<u8> = (0..parts[0].len() / 2)
            .map(|index| u8::from_str_radix(&parts[0][index * 2..index * 2 + 2], 16).expect("hex"))
            .collect();
        let expected = u32::from_str_radix(parts[1], 16).expect("hex");
        assert_eq!(page_crc(&bytes), expected, "page {}", parts[0]);
        checked += 1;
    }
    assert!(checked >= 3, "the vector file has too few pages");
}

#[test]
fn canonical_codewords_match_the_specification() {
    for line in VECTORS.lines() {
        let Some(("huffman", parts)) = fields(line) else {
            continue;
        };
        let lengths: Vec<u8> = parts[0]
            .split(',')
            .map(|v| v.parse().expect("length"))
            .collect();
        let expected: Vec<u32> = parts[1]
            .split(',')
            .map(|v| v.parse().expect("code"))
            .collect();
        let codes = Codebook::canonical_codes(&lengths).expect("codes");
        assert_eq!(codes, expected, "lengths {:?}", lengths);
    }
}

#[test]
fn lapping_windows_match_the_specification() {
    for line in VECTORS.lines() {
        let Some(("window", parts)) = fields(line) else {
            continue;
        };
        let short: usize = parts[0].parse().expect("short block");
        let n: usize = parts[1].parse().expect("block size");
        let flags: u32 = parts[2].parse().expect("flags");
        let long = flags & 4 != 0;
        let previous_long = flags & 2 != 0;
        let next_long = flags & 1 != 0;
        let expected = numbers(parts[3]);
        let window = build_window(short, n, long, previous_long, next_long);
        let step = (n / 16).max(1);
        for (index, value) in expected.iter().enumerate() {
            let ours = f64::from(window[index * step]);
            assert!(
                (ours - value).abs() < 1e-6,
                "sample {} of the {n}-sample window is {ours}, not {value}",
                index * step
            );
        }
    }
}

#[test]
fn inverse_mdct_matches_a_direct_sum() {
    for line in VECTORS.lines() {
        let Some(("mdct", parts)) = fields(line) else {
            continue;
        };
        let n: usize = parts[0].parse().expect("block size");
        let spectrum: Vec<f32> = numbers(parts[1]).iter().map(|&v| v as f32).collect();
        let expected = numbers(parts[2]);
        let mut tables = Vec::new();
        let mut out = vec![0f32; n];
        imdct(&mut tables, n, &spectrum, &mut out);
        for (index, value) in expected.iter().enumerate() {
            let ours = f64::from(out[index]);
            assert!(
                (ours - value).abs() < 1e-4,
                "sample {index} is {ours}, not {value}"
            );
        }
    }
}

#[test]
fn floor0_curves_match_the_specification() {
    let mut checked = 0;
    for line in VECTORS.lines() {
        let Some(("floor0", parts)) = fields(line) else {
            continue;
        };
        let n: usize = parts[0].parse().expect("curve length");
        let order: usize = parts[1].parse().expect("order");
        let rate: u32 = parts[2].parse().expect("rate");
        let bark_map_size: usize = parts[3].parse().expect("bark map size");
        let amplitude_bits: u32 = parts[4].parse().expect("amplitude bits");
        let amplitude_offset: u32 = parts[5].parse().expect("amplitude offset");
        let amplitude: u64 = parts[6].parse().expect("amplitude");
        let coefficients: Vec<f32> = parts[7]
            .split(',')
            .map(|value| value.parse().expect("coefficient"))
            .collect();
        let expected = numbers(parts[8]);
        let floor = Floor0::from_parts(
            order,
            rate,
            bark_map_size,
            amplitude_bits,
            amplitude_offset,
            vec![0],
        );
        let packet = Floor0Packet {
            amplitude,
            coefficients,
        };
        let mut curve = vec![0f32; n];
        floor.synthesise(&packet, &mut curve);
        for (index, value) in expected.iter().enumerate() {
            let ours = f64::from(curve[index]);
            let tolerance = 1e-4 * value.abs().max(1e-6);
            assert!(
                (ours - value).abs() <= tolerance,
                "floor0 point {index} is {ours}, not {value}"
            );
        }
        checked += 1;
    }
    assert!(checked >= 2, "the vector file has too few floor0 curves");
}

#[test]
fn floor1_curves_match_the_specification() {
    for line in VECTORS.lines() {
        let Some(("floor1", parts)) = fields(line) else {
            continue;
        };
        let n: usize = parts[0].parse().expect("curve length");
        let multiplier: u32 = parts[1].parse().expect("multiplier");
        let x_list: Vec<u32> = parts[2].split(',').map(|v| v.parse().expect("x")).collect();
        let y: Vec<u32> = parts[3].split(',').map(|v| v.parse().expect("y")).collect();
        let expected = numbers(parts[4]);
        let floor = Floor1::from_parts(x_list, multiplier);
        let packet = Floor1Packet { values: y.len(), y };
        let mut curve = vec![0f32; n];
        floor.synthesise(&packet, &mut curve);
        for (index, value) in expected.iter().enumerate() {
            let table_index = *value as usize;
            let wanted = f64::from(FLOOR1_INVERSE_DB_TABLE[table_index]);
            let ours = f64::from(curve[index]);
            assert!(
                (ours - wanted).abs() < 1e-6,
                "point {index} is {ours}, not {wanted}"
            );
        }
    }
}
