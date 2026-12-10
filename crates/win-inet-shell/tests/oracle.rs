// SPDX-License-Identifier: GPL-3.0-or-later

//! Cross-checks against the independent Python oracle in `tests/oracle.py`.
//!
//! The Oracle re-derives URL canonical forms, cookie selection, MIME sniffing
//! and a complete shell-link record from the cited specifications. Neither side
//! consumes the other's expected values: Rust compares its own results with the
//! oracle's report, and the oracle parses a record the Rust writer produced.

use std::process::Command;
use xenora_win_inet_shell::cookie::CookieJar;
use xenora_win_inet_shell::lnk::{ExtraData, ShellLink};
use xenora_win_inet_shell::mime::find_mime_from_data;
use xenora_win_inet_shell::url::{parse, resolve};

fn oracle() -> Command {
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/oracle.py");
    let mut command = Command::new("python3");
    command.arg(script);
    command
}

fn respond(command: &mut Command) -> String {
    let output = command.output().expect("run python3 tests/oracle.py");
    assert!(
        output.status.success(),
        "oracle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("oracle output is UTF-8")
}

fn from_hex(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2), "hex length");
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("hex"))
        .collect()
}

fn to_text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("UTF-8")
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[test]
fn url_cookie_and_mime_models_match_the_oracle() {
    let mut command = oracle();
    let report = respond(&mut command);
    let mut cookie_jar: Option<CookieJar> = None;
    let mut checked = 0;
    for line in report.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields.as_slice() {
            ["URL", input, expected] => {
                let url = parse(&to_text(&from_hex(input))).expect("URL parses");
                assert_eq!(
                    to_hex(url.to_canonical_string().unwrap().as_bytes()),
                    *expected,
                    "URL {}",
                    to_text(&from_hex(input))
                );
                checked += 1;
            }
            ["RESOLVE", base, reference, expected] => {
                let base = parse(&to_text(&from_hex(base))).expect("base");
                let resolved = resolve(&base, &to_text(&from_hex(reference))).expect("resolve");
                assert_eq!(
                    to_hex(resolved.to_canonical_string().unwrap().as_bytes()),
                    *expected,
                    "resolve {}",
                    to_text(&from_hex(reference))
                );
                checked += 1;
            }
            ["COOKIECASE", _] => {
                cookie_jar = Some(CookieJar::default());
            }
            ["COOKIESET", url, header] => {
                let request = parse(&to_text(&from_hex(url))).expect("cookie request");
                cookie_jar
                    .as_mut()
                    .expect("case started")
                    .set_from_response(&request, &to_text(&from_hex(header)), 1_700_000_000)
                    .expect("cookie accepted");
            }
            ["COOKIEEXPECT", url, expected] => {
                let request = parse(&to_text(&from_hex(url))).unwrap();
                assert_eq!(
                    to_hex(
                        cookie_jar
                            .as_ref()
                            .expect("case started")
                            .cookie_header(&request, 1_700_000_000)
                            .as_bytes()
                    ),
                    *expected,
                    "cookie header for {}",
                    to_text(&from_hex(url))
                );
                checked += 1;
            }
            ["COOKIEEND"] => cookie_jar = None,
            ["MIME", data, proposed, expected] => {
                let proposed = to_text(&from_hex(proposed));
                let answer = find_mime_from_data(
                    &from_hex(data),
                    (!proposed.is_empty()).then_some(proposed.as_str()),
                    0,
                )
                .expect("sniff");
                assert_eq!(to_hex(answer.as_bytes()), *expected);
                checked += 1;
            }
            _ => panic!("unexpected oracle line {line:?}"),
        }
    }
    assert!(checked >= 30, "oracle covered {checked} cases");
}

#[test]
fn oracle_builds_a_record_the_rust_reader_accepts() {
    let mut command = oracle();
    command.arg("lnk-build");
    let hex = respond(&mut command);
    let bytes = from_hex(hex.trim());
    let link = ShellLink::parse(&bytes).expect("the oracle's record parses");
    assert_eq!(link.name.as_deref(), Some("Oracle link"));
    assert_eq!(link.arguments.as_deref(), Some("--oracle"));
    assert_eq!(link.working_directory.as_deref(), Some("C:\\Oracle"));
    assert_eq!(
        link.icon_location.as_deref(),
        Some("C:\\Oracle\\guest.exe,1")
    );
    assert_eq!(link.target_path().as_deref(), Some("C:\\Oracle\\guest.exe"));
    let info = link.link_info.as_ref().unwrap();
    assert_eq!(info.volume.as_ref().unwrap().label, "Oracle");
    assert_eq!(
        info.volume.as_ref().unwrap().drive_serial_number,
        0xDEAD_BEEF
    );
    let environment = link
        .extra
        .iter()
        .find_map(|block| match block {
            ExtraData::EnvironmentVariable { target } => Some(target.as_str()),
            _ => None,
        })
        .expect("environment block");
    assert_eq!(environment, "%TEMP%\\guest.exe");
    let console = link
        .extra
        .iter()
        .find_map(|block| match block {
            ExtraData::Console(console) => Some(console),
            _ => None,
        })
        .expect("console block");
    assert_eq!(console.face_name, "Lucida Console");
    assert_eq!(console.screen_buffer_size_y, 9001);
    assert_eq!(
        link.extra.iter().find_map(|block| match block {
            ExtraData::KnownFolder { offset, .. } => Some(*offset),
            _ => None,
        }),
        Some(42)
    );
    // The Rust writer must reproduce a record the oracle reads back with the
    // same field values.
    let rewritten = link.to_bytes().unwrap();
    let mut command = oracle();
    command.arg("lnk-parse").arg(to_hex(&rewritten));
    let report = respond(&mut command);
    let mut fields = std::collections::BTreeMap::new();
    for line in report.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        assert_eq!(parts.len(), 3, "{line}");
        fields.insert(parts[1], parts[2]);
    }
    let decode = |name: &str| {
        String::from_utf8(base64_decode(
            fields.get(name).unwrap_or_else(|| panic!("{name} missing")),
        ))
        .unwrap()
    };
    assert_eq!(decode("name"), "Oracle link");
    assert_eq!(decode("arguments"), "--oracle");
    assert_eq!(decode("target"), "C:\\Oracle\\guest.exe");
    assert_eq!(decode("env"), "%TEMP%\\guest.exe");
    assert_eq!(decode("console_face"), "Lucida Console");
    assert_eq!(fields["known_folder"].to_string(), "42");
}

fn base64_decode(text: &str) -> Vec<u8> {
    let mut output = Vec::new();
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in text.bytes() {
        if byte == b'=' {
            break;
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        };
        buffer = (buffer << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    output
}
