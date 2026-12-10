// SPDX-License-Identifier: GPL-3.0-or-later

//! Independent Python codec and host IANA zoneinfo comparisons, limited to
//! the explicitly supported civic rules and years. No Windows table oracle.
use std::process::Command;

fn oracle_python() -> Command {
    let versioned = Command::new("python3.12")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    Command::new(if versioned { "python3.12" } else { "python3" })
}
use xenora_nls::{idna, timezone};

fn decode_hex(s: &str) -> String {
    let bytes: Vec<u8> = s
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    String::from_utf8(bytes).unwrap()
}

fn fields(s: &str) -> timezone::SystemTime {
    let values: Vec<u16> = s.split(',').map(|field| field.parse().unwrap()).collect();
    values.try_into().unwrap()
}

#[test]
fn python_punycode_and_iana_timezone_oracle() {
    let output = oracle_python()
        .args([
            concat!(env!("CARGO_MANIFEST_DIR"), "/tests/nls_oracle.py"),
            "--ancillary",
        ])
        .output()
        .expect("Python 3.12 and its system zoneinfo database");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = std::str::from_utf8(&output.stdout).unwrap();
    let (mut punycode, mut dns, mut zones) = (0, 0, 0);
    for record in records.lines() {
        let columns: Vec<_> = record.split('\t').collect();
        match columns.as_slice() {
            ["P", source, expected] => {
                let source = decode_hex(source);
                let expected = decode_hex(expected);
                assert_eq!(
                    idna::punycode_encode(&source).unwrap(),
                    expected,
                    "{source:?}"
                );
                assert_eq!(idna::punycode_decode(&expected).unwrap(), source);
                punycode += 1;
            }
            ["I", source, expected] => {
                let source = decode_hex(source);
                let expected = decode_hex(expected);
                assert_eq!(
                    idna::to_ascii(&source, idna::IDN_USE_STD3_ASCII_RULES).unwrap(),
                    expected
                );
                dns += 1;
            }
            ["Z", name, input, local, inverse] => {
                let input = fields(input);
                let local = fields(local);
                let inverse = fields(inverse);
                assert_eq!(
                    timezone::utc_to_local_named(input, name).unwrap(),
                    local,
                    "{name} UTC {input:?}"
                );
                assert_eq!(
                    timezone::local_to_utc_named(local, name).unwrap(),
                    inverse,
                    "{name} local {local:?}"
                );
                zones += 1;
            }
            _ => panic!("unexpected oracle record: {record}"),
        }
    }
    assert_eq!(punycode, 1033);
    assert_eq!(dns, 5);
    // Daily coverage across every zone for all 37 supported years, with
    // additional records bracketing each IANA DST transition.
    assert!(zones >= 7 * 37 * 365);
}
