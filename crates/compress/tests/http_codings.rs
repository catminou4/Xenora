// SPDX-License-Identifier: GPL-3.0-or-later

//! The HTTP content codings against vectors written by the host zlib through
//! `http_vectors.py`. The plaintexts are restated here.

use xenora_compress::{CompressError, http};

const VECTORS: &str = include_str!("vectors/http.txt");

fn plaintext(name: &str) -> Vec<u8> {
    match name {
        "greeting" => b"hello, hello, hello\n".to_vec(),
        "twice" => b"hello, hello, hello\n".repeat(2),
        "empty" => Vec::new(),
        "lines" => (0..2000)
            .flat_map(|i| format!("line {i:05} xenora loopback body\n").into_bytes())
            .collect(),
        "noise" => {
            let mut state = 1u64;
            (0..700)
                .map(|_| {
                    state = (state * 1_103_515_245 + 12345) % (1 << 31);
                    (state >> 16) as u8
                })
                .collect()
        }
        other => panic!("unknown plaintext {other}"),
    }
}

fn vectors() -> impl Iterator<Item = (&'static str, &'static str, Vec<u8>)> {
    VECTORS.lines().map(|line| {
        let mut fields = line.split(' ');
        let kind = fields.next().unwrap();
        let name = fields.next().unwrap();
        let hex = fields.next().unwrap();
        let data = (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect();
        (kind, name, data)
    })
}

fn decode(kind: &str, data: &[u8], max_output: usize) -> Result<Vec<u8>, CompressError> {
    match kind {
        "gzip" => http::gzip(data, max_output),
        "zlib" => http::zlib(data, max_output),
        other => panic!("unknown coding {other}"),
    }
}

#[test]
fn independent_streams_decode_within_their_exact_limit() {
    let mut count = 0;
    for (kind, name, data) in vectors() {
        let plain = plaintext(name);
        assert_eq!(
            decode(kind, &data, plain.len()).as_deref(),
            Ok(plain.as_slice()),
            "{kind} {name}"
        );
        if !plain.is_empty() {
            assert!(
                decode(kind, &data, plain.len() - 1).is_err(),
                "{kind} {name}"
            );
        }
        count += 1;
    }
    assert_eq!(count, 11);
}

#[test]
fn truncated_and_damaged_streams_are_rejected() {
    for (kind, name, data) in vectors() {
        // A stream of two members is still whole after the first one.
        let step = data.len() / 200 + 1;
        for length in (0..data.len()).step_by(step) {
            let result = decode(kind, &data[..length], 1 << 20);
            if name == "twice" && length == data.len() / 2 {
                assert_eq!(result.unwrap(), plaintext("greeting"));
            } else {
                assert!(result.is_err(), "{kind} {name} cut at {length}");
            }
        }
        // The checksum covers every plaintext byte.
        let trailer = if kind == "gzip" { 8 } else { 4 };
        for offset in data.len() - trailer..data.len() {
            let mut damaged = data.clone();
            damaged[offset] ^= 1;
            assert!(decode(kind, &damaged, 1 << 20).is_err(), "{kind} {name}");
        }
        let mut extended = data.clone();
        extended.push(0);
        assert!(decode(kind, &extended, 1 << 20).is_err(), "{kind} {name}");
    }
}
