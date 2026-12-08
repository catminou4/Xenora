// SPDX-License-Identifier: GPL-3.0-or-later
//! Replays of the RFC 8448 traces. The expected octets are copied from the RFC
//! by `tests/rfc8448/extract.py`; none of them are produced by this crate.
//!
//! A trace was written by another implementation, so its ClientHello is
//! installed in the replaying client instead of being generated. Everything the
//! server sends is then processed as received, and everything the client sends
//! after ServerHello must match the trace octet for octet.
use super::codec::{Reader, extensions, words};
use super::{
    ClientConfig, Connection, Identity, ServerConfig, Side, Suite, derive_secret,
    hkdf_expand_label, hkdf_extract, parse_certificate_body, schedule, verify_signature,
};
use crate::pk::{HashAlgorithm, SigningKey};
use crate::x509::Certificate;

const TRACE: &str = include_str!("../../tests/rfc8448/trace.tsv");
const SHA256: HashAlgorithm = HashAlgorithm::Sha256;
/// 2017-07-14, inside the validity of the trace certificates.
const NOW: i64 = 1_500_000_000;

fn get(section: u8, step: u8, name: &str) -> Vec<u8> {
    let prefix = format!("{section}\t{step}\t");
    let hex = TRACE
        .lines()
        .filter(|line| line.starts_with(&prefix))
        .find_map(|line| {
            let mut fields = line.split('\t').skip(4);
            (fields.next() == Some(name)).then(|| fields.next().unwrap_or(""))
        })
        .unwrap_or_else(|| panic!("no field {name} at {section}.{step}"));
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
        .collect()
}

fn array<const N: usize>(bytes: Vec<u8>) -> [u8; N] {
    bytes.try_into().unwrap()
}

fn leaf(certificate_message: &[u8]) -> Certificate {
    parse_certificate_body(&certificate_message[4..])
        .unwrap()
        .remove(0)
}

/// Install a trace ClientHello in a new client.
fn replay_client(hello: &[u8], x25519: [u8; 32], p256: [u8; 32], root: Certificate) -> Connection {
    let config = ClientConfig::new("server", vec![root], NOW, [0; 32], x25519, p256);
    let (mut connection, _) = Connection::client(config).unwrap();
    install_hello(&mut connection, hello);
    connection.core.transcript = hello.to_vec();
    connection
}

fn install_hello(connection: &mut Connection, hello: &[u8]) {
    let mut reader = Reader(&hello[4..]);
    reader.u16().unwrap();
    reader.take(32).unwrap();
    let session_id = reader.vec8().unwrap().to_vec();
    let suites = words(reader.vec16().unwrap()).unwrap();
    reader.vec8().unwrap();
    let list = extensions(reader.vec16().unwrap()).unwrap();
    connection.core.compatibility = !session_id.is_empty();
    let Side::Client(client) = &mut connection.side else {
        panic!("client replay");
    };
    client.session_id = session_id;
    client.suites = suites.into_iter().filter_map(Suite::from_id).collect();
    client.sent = list.iter().map(|(kind, _)| *kind).collect();
    client.check_name = false;
}

#[test]
fn key_schedule_of_the_one_rtt_trace() {
    let zeros = [0; 32];
    let early = hkdf_extract(SHA256, &zeros, &zeros);
    assert_eq!(early, get(3, 4, "secret"));
    let derived = derive_secret(SHA256, &early, "derived", &[]).unwrap();
    assert_eq!(derived, get(3, 7, "expanded"));
    let shared = super::shared_secret(
        0x1d,
        &array(get(3, 1, "private key")),
        &[1; 32],
        &get(3, 5, "public key"),
    )
    .unwrap();
    assert_eq!(shared, get(3, 8, "IKM"));
    let handshake = hkdf_extract(SHA256, &derived, &shared);
    assert_eq!(handshake, get(3, 8, "secret"));

    let mut transcript = get(3, 2, "ClientHello");
    transcript.extend(get(3, 6, "ServerHello"));
    let client = derive_secret(SHA256, &handshake, "c hs traffic", &transcript).unwrap();
    assert_eq!(client, get(3, 9, "expanded"));
    let server = derive_secret(SHA256, &handshake, "s hs traffic", &transcript).unwrap();
    assert_eq!(server, get(3, 10, "expanded"));
    let derived = derive_secret(SHA256, &handshake, "derived", &[]).unwrap();
    let master = hkdf_extract(SHA256, &derived, &zeros);
    assert_eq!(master, get(3, 12, "secret"));
    assert_eq!(
        hkdf_expand_label(SHA256, &server, "key", &[], 16).unwrap(),
        get(3, 14, "key expanded")
    );
    assert_eq!(
        hkdf_expand_label(SHA256, &server, "iv", &[], 12).unwrap(),
        get(3, 14, "iv expanded")
    );

    for (step, name) in [
        (15, "EncryptedExtensions"),
        (16, "Certificate"),
        (17, "CertificateVerify"),
    ] {
        transcript.extend(get(3, step, name));
    }
    assert_eq!(
        schedule::finished_mac(SHA256, &server, &transcript).unwrap(),
        get(3, 18, "finished")
    );
    transcript.extend(get(3, 19, "Finished"));
    for (label, step) in [
        ("c ap traffic", 21),
        ("s ap traffic", 22),
        ("exp master", 23),
    ] {
        assert_eq!(
            derive_secret(SHA256, &master, label, &transcript).unwrap(),
            get(3, step, "expanded"),
            "{label}"
        );
    }
    transcript.extend(get(3, 41, "Finished"));
    let resumption = derive_secret(SHA256, &master, "res master", &transcript).unwrap();
    assert_eq!(resumption, get(3, 44, "expanded"));
    assert_eq!(
        hkdf_expand_label(SHA256, &resumption, "resumption", &[0, 0], 32).unwrap(),
        get(3, 48, "expanded")
    );
}

#[test]
fn psk_binder_of_the_resumption_trace() {
    let psk = get(3, 48, "expanded");
    let prefix = get(4, 4, "ClientHello prefix");
    let hello = get(4, 5, "payload");
    // The prefix ends before the two-octet binders list length.
    assert_eq!(hello.len(), prefix.len() + 2 + 1 + 32);
    assert_eq!(&hello[..prefix.len()], &prefix[..]);
    assert_eq!(SHA256.digest(&prefix), get(4, 4, "binder hash"));
    let binder = schedule::binder(SHA256, &psk, &prefix).unwrap();
    assert_eq!(binder, get(4, 4, "finished"));
    assert_eq!(&hello[prefix.len() + 3..], &binder[..]);
}

#[test]
fn client_replay_of_the_one_rtt_trace() {
    let certificate = leaf(&get(3, 16, "Certificate"));
    let mut client = replay_client(
        &get(3, 2, "ClientHello"),
        array(get(3, 1, "private key")),
        [1; 32],
        certificate,
    );
    let first = client.handshake(&get(3, 13, "complete record")).unwrap();
    assert!(first.output.is_empty() && !first.complete);
    let second = client.handshake(&get(3, 20, "complete record")).unwrap();
    assert!(second.complete);
    assert_eq!(second.output, get(3, 42, "complete record"));
    assert_eq!(client.cipher_suite(), Some(0x1301));
    let (key, iv) = client.core.write.as_ref().unwrap().key_and_iv();
    assert_eq!(key, get(3, 43, "key expanded"));
    assert_eq!(iv, get(3, 43, "iv expanded"));

    // NewSessionTicket, application data both ways, then both alerts.
    let ticket = client.decrypt(&get(3, 50, "complete record")).unwrap();
    assert!(ticket.post_handshake && ticket.output.is_empty());
    let session = client.take_session().expect("ticket");
    assert_eq!(session.psk, get(3, 48, "expanded"));
    assert_eq!(
        client.encrypt(&get(3, 52, "payload")).unwrap(),
        get(3, 52, "complete record")
    );
    let data = client.decrypt(&get(3, 53, "complete record")).unwrap();
    assert_eq!(data.plaintext, get(3, 53, "payload"));
    assert_eq!(client.close().unwrap(), get(3, 54, "complete record"));
    assert!(
        client
            .decrypt(&get(3, 55, "complete record"))
            .unwrap()
            .closed
    );
}

#[test]
fn client_replay_of_the_hello_retry_request_trace() {
    let certificate = leaf(&get(5, 21, "Certificate"));
    let first = get(5, 2, "ClientHello");
    let second = get(5, 7, "ClientHello");
    let mut client = replay_client(
        &first,
        array(get(5, 1, "private key")),
        array(get(5, 6, "private key")),
        certificate,
    );
    let retry = client.handshake(&get(5, 5, "complete record")).unwrap();
    assert!(!retry.output.is_empty() && client.retried());
    // Swap the ClientHello this crate generated for the trace's second one.
    install_hello(&mut client, &second);
    let retry_message = get(5, 5, "payload");
    let mut transcript = vec![254, 0, 0, 32];
    transcript.extend(SHA256.digest(&first));
    transcript.extend(&retry_message);
    assert!(client.core.transcript.starts_with(&transcript));
    transcript.extend(&second);
    client.core.transcript = transcript;

    assert!(
        !client
            .handshake(&get(5, 18, "complete record"))
            .unwrap()
            .complete
    );
    assert_eq!(client.group(), Some(0x17));
    let flight = client.handshake(&get(5, 25, "complete record")).unwrap();
    assert!(flight.complete);
    assert_eq!(flight.output, get(5, 47, "complete record"));
    assert_eq!(client.close().unwrap(), get(5, 53, "complete record"));
    assert!(
        client
            .decrypt(&get(5, 54, "complete record"))
            .unwrap()
            .closed
    );
}

#[test]
fn client_replay_of_the_compatibility_mode_trace() {
    let certificate = leaf(&get(7, 17, "Certificate"));
    let mut client = replay_client(
        &get(7, 2, "ClientHello"),
        array(get(7, 1, "private key")),
        [1; 32],
        certificate,
    );
    let mut input = get(7, 7, "complete record");
    input.extend(get(7, 8, "complete record"));
    input.extend(get(7, 21, "complete record"));
    let result = client.handshake(&input).unwrap();
    assert!(result.complete);
    assert_eq!(result.consumed, input.len());
    let mut expected = get(7, 39, "complete record");
    expected.extend(get(7, 44, "complete record"));
    assert_eq!(result.output, expected);
}

#[test]
fn client_authentication_trace_is_accepted() {
    let certificate = leaf(&get(6, 17, "Certificate"));
    let mut client = replay_client(
        &get(6, 2, "ClientHello"),
        array(get(6, 1, "private key")),
        [1; 32],
        certificate,
    );
    client.handshake(&get(6, 13, "complete record")).unwrap();
    // ECDSA P-256 CertificateVerify after a CertificateRequest.
    assert!(
        client
            .handshake(&get(6, 21, "complete record"))
            .unwrap()
            .complete
    );

    // The trace client's own CertificateVerify, as a server checks it.
    let client_certificate = get(6, 41, "Certificate");
    let mut transcript = get(6, 2, "ClientHello");
    transcript.extend(get(6, 13, "payload"));
    transcript.extend(get(6, 21, "payload"));
    transcript.extend(&client_certificate);
    let verify = get(6, 42, "CertificateVerify");
    verify_signature(
        false,
        &verify[4..],
        &leaf(&client_certificate),
        &[0x0804],
        SHA256,
        &transcript,
    )
    .unwrap();
    // The server context string must not verify a client signature.
    assert!(
        verify_signature(
            true,
            &verify[4..],
            &leaf(&client_certificate),
            &[0x0804],
            SHA256,
            &transcript
        )
        .is_err()
    );
}

#[test]
fn server_replay_reproduces_server_hello_and_handshake_secrets() {
    let identity = Identity {
        certificates: vec![leaf(&get(3, 16, "Certificate"))],
        key: SigningKey::Rsa {
            modulus: get(2, 0, "modulus (public)"),
            private_exponent: get(2, 0, "private exponent"),
        },
    };
    let hello = get(3, 6, "ServerHello");
    let config = ServerConfig::new(
        identity,
        NOW,
        array(hello[6..38].to_vec()),
        array(get(3, 5, "private key")),
        [1; 32],
    );
    let mut server = Connection::server(config).unwrap();
    let result = server.handshake(&get(3, 3, "complete record")).unwrap();
    let expected = get(3, 13, "complete record");
    assert_eq!(&result.output[..expected.len()], &expected[..]);
    assert_eq!(server.core.client_handshake, get(3, 9, "expanded"));
    assert_eq!(server.core.server_handshake, get(3, 10, "expanded"));
    assert_eq!(server.server_name(), Some("server"));
}
