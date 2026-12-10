// SPDX-License-Identifier: GPL-3.0-or-later

//! Fixed-budget defensive parser robustness checks with reproducible inputs.

use xenora_tls::der;
use xenora_tls::pkcs7::{authenticode_digest, verify_authenticode, verify_signed_data};
use xenora_tls::x509::{Certificate, Purpose};

const NOW: i64 = 1_796_428_800;
const INPUTS: usize = 512;
const MAX_BYTES: usize = 256;

fn next(state: &mut u32) -> u32 {
    *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
    *state
}

fn parse_arbitrary(bytes: &[u8]) {
    // Each entry point must return normally for an arbitrary, bounded input.
    // Both accepted and rejected encodings are valid outcomes in this check.
    let _ = der::validate(bytes);
    let _ = Certificate::parse(bytes);
    let _ = verify_signed_data(bytes, None, &[], NOW, Purpose::CodeSigning);
    let _ = authenticode_digest(bytes);
    let _ = verify_authenticode(bytes, &[], NOW);
}

#[test]
fn bounded_arbitrary_and_sequence_wrapped_inputs_return_without_panicking() {
    let mut seed = 0x5845_4e4f;
    for _ in 0..INPUTS {
        let size = next(&mut seed) as usize % (MAX_BYTES + 1);
        let bytes: Vec<u8> = (0..size).map(|_| (next(&mut seed) >> 24) as u8).collect();
        parse_arbitrary(&bytes);

        // Give the same input a valid short-form SEQUENCE header so its
        // contents reach structural DER validation.
        let body = &bytes[..bytes.len().min(127)];
        let mut sequence = Vec::with_capacity(body.len() + 2);
        sequence.extend_from_slice(&[0x30, body.len() as u8]);
        sequence.extend_from_slice(body);
        parse_arbitrary(&sequence);
    }
}

#[test]
fn signed_message_and_pe_prefixes_are_rejected() {
    let roots = [Certificate::parse(include_bytes!("../../../fixtures/pki/root.der")).unwrap()];
    let message = include_bytes!("../../../fixtures/pki/encapsulated.p7");
    assert!(verify_signed_data(message, None, &roots, NOW, Purpose::CodeSigning).is_ok());
    for end in 0..message.len() {
        let partial = &message[..end];
        assert!(der::validate(partial).is_err(), "message prefix: {end}");
        assert!(
            verify_signed_data(partial, None, &roots, NOW, Purpose::CodeSigning).is_err(),
            "message prefix: {end}"
        );
    }

    let pe = include_bytes!("../../../fixtures/pe/tls-x509-sspi/signed-target.exe");
    assert!(verify_authenticode(pe, &roots, NOW).is_ok());
    for end in (0..pe.len()).step_by(17) {
        assert!(
            verify_authenticode(&pe[..end], &roots, NOW).is_err(),
            "signed PE prefix: {end}"
        );
    }
    assert!(verify_authenticode(&pe[..pe.len() - 1], &roots, NOW).is_err());
}
