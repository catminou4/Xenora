// SPDX-License-Identifier: GPL-3.0-or-later
use xenora_tls::Error;
use xenora_tls::der::{Reader, unsigned_integer};
use xenora_tls::pk::SigningKey;
use xenora_tls::tls12::{
    ClientConfig, ECDHE_ECDSA_AES128_GCM, ECDHE_RSA_AES128_GCM, ServerConfig, TlsConnection,
};
use xenora_tls::x509::Certificate;

const ROOT: &[u8] = include_bytes!("../../../fixtures/pki/root.der");
const INTERMEDIATE: &[u8] = include_bytes!("../../../fixtures/pki/intermediate.der");
const SERVER_EC: &[u8] = include_bytes!("../../../fixtures/pki/server.der");
const SERVER_RSA: &[u8] = include_bytes!("../../../fixtures/pki/server-rsa.der");
const RSA_KEY: &[u8] = include_bytes!("../../../fixtures/pki/server-rsa.key");
const EC_KEY: &[u8; 32] = include_bytes!("../../../fixtures/pki/server-p256.key");
const NOW: i64 = 1_796_428_800;

fn scalar(n: u8) -> [u8; 32] {
    let mut output = [0; 32];
    output[31] = n;
    output
}

fn rsa_key() -> SigningKey {
    let mut reader = Reader::new(RSA_KEY);
    let mut fields = Reader::new(reader.expect(0x30).unwrap().value);
    assert_eq!(fields.expect(2).unwrap().value, [0]);
    let modulus = unsigned_integer(fields.expect(2).unwrap().value)
        .unwrap()
        .to_vec();
    fields.expect(2).unwrap(); // public exponent
    let private_exponent = unsigned_integer(fields.expect(2).unwrap().value)
        .unwrap()
        .to_vec();
    SigningKey::Rsa {
        modulus,
        private_exponent,
    }
}

fn make_client(name: &str, roots: Vec<Certificate>, now: i64) -> (TlsConnection, Vec<u8>) {
    TlsConnection::client(ClientConfig {
        server_name: name.into(),
        roots,
        now,
        random: [1; 32],
        ephemeral: scalar(5),
    })
    .unwrap()
}

fn make_server(certificate: &[u8], key: SigningKey) -> TlsConnection {
    TlsConnection::server(ServerConfig {
        certificates: vec![
            Certificate::parse(certificate).unwrap(),
            Certificate::parse(INTERMEDIATE).unwrap(),
        ],
        signing_key: key,
        random: [2; 32],
        ephemeral: scalar(7),
    })
    .unwrap()
}

fn frame(message: &[u8]) -> Vec<u8> {
    let mut record = vec![22, 3, 3];
    record.extend_from_slice(&(message.len() as u16).to_be_bytes());
    record.extend_from_slice(message);
    record
}

fn join_records(mut records: &[u8]) -> Vec<u8> {
    let mut message = Vec::new();
    while !records.is_empty() {
        assert_eq!(records[..3], [22, 3, 3]);
        let len = u16::from_be_bytes(records[3..5].try_into().unwrap()) as usize;
        message.extend_from_slice(&records[5..5 + len]);
        records = &records[5 + len..];
    }
    message
}

fn complete(certificate: &[u8], key: SigningKey, suite: u16) -> (TlsConnection, TlsConnection) {
    let (mut client, hello) =
        make_client("xenora.local", vec![Certificate::parse(ROOT).unwrap()], NOW);
    let mut server = make_server(certificate, key);

    // TCP truncation consumes nothing. Handshake messages may straddle records.
    assert_eq!(server.handshake(&hello[..3]), Err(Error::IncompleteMessage));
    let hello = join_records(&hello);
    let split = frame(&hello[..2]);
    assert!(server.handshake(&split).unwrap().output.is_empty());
    let flight = server.handshake(&frame(&hello[2..])).unwrap();
    assert!(!flight.complete);
    assert_eq!(server.cipher_suite(), Some(suite));

    // Coalesce the entire server flight into one TLS record, then fragment the
    // trailing handshake message without requiring the caller to replay data.
    let message = join_records(&flight.output);
    let mut prefix = frame(&message[..message.len() - 2]);
    let prefix_len = prefix.len();
    let tail = frame(&message[message.len() - 2..]);
    prefix.extend_from_slice(&tail[..4]);
    let partial = client.handshake(&prefix).unwrap();
    assert_eq!(partial.consumed, prefix_len);
    assert!(partial.output.is_empty());
    let client_flight = client.handshake(&tail).unwrap();
    assert!(!client_flight.complete);
    assert_eq!(client.cipher_suite(), Some(suite));
    assert_eq!(client.peer_certificate().unwrap().der, certificate);
    let server_flight = server.handshake(&client_flight.output).unwrap();
    assert!(server_flight.complete);

    // A first application record can be coalesced with Server Finished.
    let mut last_flight = server_flight.output;
    let handshake_len = last_flight.len();
    last_flight.extend(server.encrypt(b"first server message").unwrap());
    let finished = client.handshake(&last_flight).unwrap();
    assert!(finished.complete);
    assert_eq!(finished.consumed, handshake_len);
    assert!(finished.output.is_empty());
    assert_eq!(
        client
            .decrypt(&last_flight[handshake_len..])
            .unwrap()
            .plaintext,
        b"first server message"
    );
    (client, server)
}

#[test]
fn ecdsa_handshake_stream_and_close() {
    let (mut client, mut server) =
        complete(SERVER_EC, SigningKey::P256(*EC_KEY), ECDHE_ECDSA_AES128_GCM);
    let first = client.encrypt(b"hello").unwrap();
    let second = client.encrypt(b"world").unwrap();
    let mut combined = first.clone();
    combined.extend(second);
    assert_eq!(
        server.decrypt(&combined[..first.len() - 1]),
        Err(Error::IncompleteMessage)
    );
    let decrypted = server.decrypt(&combined).unwrap();
    assert_eq!(decrypted.consumed, first.len());
    assert_eq!(decrypted.plaintext, b"hello");
    assert_eq!(
        server
            .decrypt(&combined[decrypted.consumed..])
            .unwrap()
            .plaintext,
        b"world"
    );

    // Each authentication failure is terminal on the affected copy.
    let encrypted = server.encrypt(b"authenticated").unwrap();
    for index in [0, 5, 13, encrypted.len() - 1] {
        let mut tampered = encrypted.clone();
        tampered[index] ^= 1;
        let mut receiver = client.clone();
        assert_eq!(receiver.decrypt(&tampered), Err(Error::BadDigest));
        assert!(!receiver.is_complete());
        assert_eq!(receiver.decrypt(&encrypted), Err(Error::Closed));
    }
    assert_eq!(
        client.decrypt(&encrypted).unwrap().plaintext,
        b"authenticated"
    );
    let mut replay = client.clone();
    assert_eq!(replay.decrypt(&encrypted), Err(Error::BadDigest));

    assert!(server.decrypt(&client.close().unwrap()).unwrap().closed);
    assert!(client.decrypt(&server.close().unwrap()).unwrap().closed);
    assert_eq!(client.encrypt(b"after close"), Err(Error::Closed));
    assert_eq!(client.close(), Err(Error::Closed));
}

#[test]
fn rsa_handshake() {
    let (mut client, mut server) = complete(SERVER_RSA, rsa_key(), ECDHE_RSA_AES128_GCM);
    let data = vec![42; 16_384];
    let encrypted = client.encrypt(&data).unwrap();
    assert_eq!(server.decrypt(&encrypted).unwrap().plaintext, data);
    assert_eq!(client.encrypt(&[42; 16_385]), Err(Error::Limit));
}

#[test]
fn refuses_invalid_peer_identity_and_modified_key_exchange() {
    let roots = vec![Certificate::parse(ROOT).unwrap()];
    let (mut client, hello) = make_client("wrong.local", roots.clone(), NOW);
    let key = SigningKey::P256(*EC_KEY);
    let mut server = make_server(SERVER_EC, key.clone());
    let flight = server.handshake(&hello).unwrap();
    assert_eq!(client.handshake(&flight.output), Err(Error::WrongPrincipal));
    assert!(!client.is_complete());

    // Locate the ServerKeyExchange signature (record/message framing is public).
    let (mut client, hello) = make_client("xenora.local", roots, NOW);
    let mut server = make_server(SERVER_EC, key);
    let mut flight = server.handshake(&hello).unwrap().output;
    let mut offset = 0;
    loop {
        let size = u16::from_be_bytes(flight[offset + 3..offset + 5].try_into().unwrap()) as usize;
        if flight[offset + 5] == 12 {
            flight[offset + 5 + size - 1] ^= 1;
            break;
        }
        offset += 5 + size;
    }
    assert_eq!(client.handshake(&flight), Err(Error::InvalidSignature));
    assert!(!client.is_complete());
}
