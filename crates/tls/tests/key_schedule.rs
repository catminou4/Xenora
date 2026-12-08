// SPDX-License-Identifier: GPL-3.0-or-later
//! HKDF-Expand-Label and Derive-Secret against the Python oracle in
//! `fixtures/pki/modern.py`, which also checks the vectors with OpenSSL.
//! RFC 8448 covers SHA-256 only; these add SHA-384.
use xenora_tls::pk::HashAlgorithm;
use xenora_tls::tls13::{derive_secret, hkdf_expand_label};

fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
        .collect()
}

#[test]
fn labelled_derivations_match_the_oracle() {
    let mut counts = [0; 2];
    for line in include_str!("vectors/schedule.txt").lines().skip(1) {
        let fields: Vec<&str> = line.split('\t').collect();
        let [kind, hash, secret, label, data, output] = fields[..] else {
            panic!("malformed vector");
        };
        let (hash, at) = match hash {
            "sha256" => (HashAlgorithm::Sha256, 0),
            "sha384" => (HashAlgorithm::Sha384, 1),
            other => panic!("unknown hash {other}"),
        };
        let (secret, data, output) = (bytes(secret), bytes(data), bytes(output));
        let actual = match kind {
            "derive" => derive_secret(hash, &secret, label, &data),
            _ => hkdf_expand_label(hash, &secret, label, &data, output.len()),
        };
        assert_eq!(actual.unwrap(), output, "{hash:?} {label}");
        counts[at] += 1;
    }
    assert_eq!(counts, [9, 9]);
}
