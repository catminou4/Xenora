// SPDX-License-Identifier: GPL-3.0-or-later
//! In-memory TLS 1.3 connections between this crate's client and server, and
//! the refusals of RFC 8446. Agreement between the two ends is not evidence of
//! interoperability; the RFC 8448 replays in `src/tls13/rfc8448.rs` are the
//! independent check.
use xenora_tls::Error;
use xenora_tls::der::{Reader, unsigned_integer};
use xenora_tls::pk::SigningKey;
use xenora_tls::tls13::{
    ClientAuth, ClientConfig, Connection, GROUP_SECP256R1, GROUP_X25519, Identity, MAX_PLAINTEXT,
    ServerConfig, Session, Suite,
};
use xenora_tls::x509::Certificate;

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../fixtures/pki/", $name)).as_slice()
    };
}

const NOW: i64 = 1_796_428_800;
const NAME: &str = "xenora.local";
const TICKET_KEY: [u8; 32] = [9; 32];

#[derive(Clone, Copy, Debug)]
enum Kind {
    Ed25519,
    P384,
    P256,
    Rsa,
}

fn certificate(der: &[u8]) -> Certificate {
    Certificate::parse(der).unwrap()
}

fn rsa_key() -> SigningKey {
    let mut reader = Reader::new(fixture!("server-rsa.key"));
    let mut fields = Reader::new(reader.expect(0x30).unwrap().value);
    fields.expect(2).unwrap();
    let modulus = unsigned_integer(fields.expect(2).unwrap().value)
        .unwrap()
        .to_vec();
    fields.expect(2).unwrap();
    let private_exponent = unsigned_integer(fields.expect(2).unwrap().value)
        .unwrap()
        .to_vec();
    SigningKey::Rsa {
        modulus,
        private_exponent,
    }
}

fn server_identity(kind: Kind) -> (Identity, Certificate) {
    let (leaf, key, extra, root) = match kind {
        Kind::Ed25519 => (
            fixture!("ed25519-server.der"),
            SigningKey::Ed25519(fixture!("ed25519-server.key").try_into().unwrap()),
            None,
            fixture!("ed25519-root.der"),
        ),
        Kind::P384 => (
            fixture!("p384-server.der"),
            SigningKey::P384(fixture!("p384-server.key").try_into().unwrap()),
            None,
            fixture!("p384-root.der"),
        ),
        Kind::P256 => (
            fixture!("server.der"),
            SigningKey::P256(fixture!("server-p256.key").try_into().unwrap()),
            Some(fixture!("intermediate.der")),
            fixture!("root.der"),
        ),
        Kind::Rsa => (
            fixture!("server-rsa.der"),
            rsa_key(),
            Some(fixture!("intermediate.der")),
            fixture!("root.der"),
        ),
    };
    let mut certificates = vec![certificate(leaf)];
    certificates.extend(extra.map(certificate));
    (Identity { certificates, key }, certificate(root))
}

fn client_identity(kind: Kind) -> (Identity, Certificate) {
    let (leaf, key, root) = match kind {
        Kind::Ed25519 => (
            fixture!("ed25519-client.der"),
            SigningKey::Ed25519(fixture!("ed25519-client.key").try_into().unwrap()),
            fixture!("ed25519-root.der"),
        ),
        _ => (
            fixture!("p384-client.der"),
            SigningKey::P384(fixture!("p384-client.key").try_into().unwrap()),
            fixture!("p384-root.der"),
        ),
    };
    (
        Identity {
            certificates: vec![certificate(leaf)],
            key,
        },
        certificate(root),
    )
}

fn scalar(value: u8) -> [u8; 32] {
    let mut output = [0; 32];
    output[0] = value;
    output[31] = value;
    output
}

fn configs(kind: Kind) -> (ClientConfig, ServerConfig) {
    let (identity, root) = server_identity(kind);
    let client = ClientConfig::new(NAME, vec![root], NOW, [1; 32], scalar(2), scalar(3));
    let mut server = ServerConfig::new(identity, NOW, [4; 32], scalar(5), scalar(6));
    server.ticket_key = Some(TICKET_KEY);
    (client, server)
}

/// Move handshake records between the peers until both finish.
fn drive(client: &mut Connection, server: &mut Connection, hello: Vec<u8>) -> Result<(), Error> {
    let mut to_server = hello;
    let mut to_client = Vec::new();
    for _ in 0..6 {
        if !to_server.is_empty() {
            let input = std::mem::take(&mut to_server);
            let result = server.handshake(&input)?;
            assert_eq!(result.consumed, input.len(), "server consumed the flight");
            to_client = result.output;
        }
        if !to_client.is_empty() {
            let input = std::mem::take(&mut to_client);
            if client.is_complete() {
                // A NewSessionTicket sent after the client's Finished.
                let result = client.decrypt(&input)?;
                assert!(result.post_handshake);
                assert_eq!(result.consumed, input.len());
            } else {
                let result = client.handshake(&input)?;
                to_server = result.output;
            }
        }
        if client.is_complete() && server.is_complete() && to_server.is_empty() {
            return Ok(());
        }
    }
    panic!("handshake did not finish");
}

fn connect(client: ClientConfig, server: ServerConfig) -> Result<(Connection, Connection), Error> {
    let (mut client, hello) = Connection::client(client)?;
    let mut server = Connection::server(server)?;
    drive(&mut client, &mut server, hello)?;
    Ok((client, server))
}

fn send(from: &mut Connection, to: &mut Connection, size: usize) {
    let message: Vec<u8> = (0..size).map(|n| (n * 31 % 251) as u8).collect();
    let record = from.encrypt(&message).unwrap();
    assert_eq!(record.len(), size + 22);
    assert_eq!(record[..3], [23, 3, 3]);
    let result = to.decrypt(&record).unwrap();
    assert_eq!(result.plaintext, message);
    assert_eq!(result.consumed, record.len());
    assert!(!result.post_handshake && !result.closed);
}

fn exchange(client: &mut Connection, server: &mut Connection, size: usize) {
    send(client, server, size);
    send(server, client, size);
}

#[test]
fn every_suite_group_and_server_key() {
    for kind in [Kind::Ed25519, Kind::P384, Kind::P256, Kind::Rsa] {
        for suite in Suite::ALL {
            for group in [GROUP_X25519, GROUP_SECP256R1] {
                let (mut client, server) = configs(kind);
                client.suites = vec![suite];
                client.groups = vec![group];
                let (mut client, mut server) = connect(client, server).unwrap();
                assert_eq!(client.cipher_suite(), Some(suite.id()), "{kind:?}");
                assert_eq!(server.group(), Some(group));
                assert!(!client.retried() && !client.resumed());
                assert_eq!(client.server_name(), Some(NAME));
                assert_eq!(server.server_name(), Some(NAME));
                assert!(client.peer_certificate().is_some());
                assert!(server.peer_certificate().is_none());
                exchange(&mut client, &mut server, 77);
            }
        }
    }
}

#[test]
fn full_size_records_and_bounded_padding() {
    let (client, server) = configs(Kind::Ed25519);
    let (mut client, mut server) = connect(client, server).unwrap();
    exchange(&mut client, &mut server, MAX_PLAINTEXT);
    exchange(&mut client, &mut server, 0);
    assert_eq!(client.encrypt(&[0; MAX_PLAINTEXT + 1]), Err(Error::Limit));
    assert_eq!(
        client.encrypt_padded(&[0; MAX_PLAINTEXT], 1),
        Err(Error::Limit)
    );
    assert_eq!(client.encrypt_padded(b"x", usize::MAX), Err(Error::Limit));
    // Padding hides the length; the content type survives trailing zeros.
    let record = client.encrypt_padded(&[7, 0, 0], 1000).unwrap();
    assert_eq!(record.len(), 5 + 3 + 1 + 1000 + 16);
    assert_eq!(server.decrypt(&record).unwrap().plaintext, [7, 0, 0]);
}

#[test]
fn alpn_is_chosen_by_server_preference_and_mismatch_fails() {
    let (mut client, mut server) = configs(Kind::Ed25519);
    client.alpn = vec![b"http/1.1".to_vec(), b"h2".to_vec()];
    server.alpn = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    let (client, server) = connect(client, server).unwrap();
    assert_eq!(client.alpn(), Some(&b"h2"[..]));
    assert_eq!(server.alpn(), Some(&b"h2"[..]));

    let (mut client, mut server) = configs(Kind::Ed25519);
    client.alpn = vec![b"http/1.1".to_vec()];
    server.alpn = vec![b"h2".to_vec()];
    let (mut client, hello) = Connection::client(client).unwrap();
    let mut server = Connection::server(server).unwrap();
    assert_eq!(server.handshake(&hello), Err(Error::NoApplicationProtocol));
    // The alert reaches the client with description 120.
    let alert = server.take_alert().unwrap();
    assert_eq!(alert, [21, 3, 3, 0, 2, 2, 120]);
    assert_eq!(client.handshake(&alert), Err(Error::PeerAlert(120)));
    assert!(client.take_alert().is_none());
    assert_eq!(client.handshake(&alert), Err(Error::InvalidState));

    // A client that offers nothing is not refused.
    let (client, mut server) = configs(Kind::Ed25519);
    server.alpn = vec![b"h2".to_vec()];
    let (client, _) = connect(client, server).unwrap();
    assert_eq!(client.alpn(), None);
}

#[test]
fn mutual_authentication() {
    for kind in [Kind::Ed25519, Kind::P384] {
        let (mut client, mut server) = configs(Kind::Ed25519);
        let (identity, root) = client_identity(kind);
        client.identity = Some(identity.clone());
        server.client_auth = Some(ClientAuth {
            roots: vec![root],
            required: true,
        });
        let (mut client, mut server) = connect(client, server).unwrap();
        assert_eq!(
            server.peer_certificate().unwrap().der,
            identity.certificates[0].der
        );
        assert_eq!(server.verified_peer_chain().len(), 2);
        exchange(&mut client, &mut server, 12);
    }
}

#[test]
fn missing_or_untrusted_client_certificates() {
    let (identity, root) = client_identity(Kind::Ed25519);
    for required in [true, false] {
        let (client, mut server) = configs(Kind::Ed25519);
        server.client_auth = Some(ClientAuth {
            roots: vec![root.clone()],
            required,
        });
        let result = connect(client, server);
        if required {
            assert_eq!(result.err(), Some(Error::CertificateRequired));
        } else {
            assert!(result.unwrap().1.peer_certificate().is_none());
        }
    }
    let (mut client, mut server) = configs(Kind::Ed25519);
    client.identity = Some(identity);
    server.client_auth = Some(ClientAuth {
        roots: vec![certificate(fixture!("p384-root.der"))],
        required: true,
    });
    assert_eq!(connect(client, server).err(), Some(Error::UntrustedRoot));
}

#[test]
fn server_certificate_policy() {
    let (mut client, server) = configs(Kind::Ed25519);
    client.server_name = "other.local".into();
    assert_eq!(connect(client, server).err(), Some(Error::WrongPrincipal));
    let (mut client, server) = configs(Kind::Ed25519);
    client.roots = vec![certificate(fixture!("p384-root.der"))];
    assert_eq!(connect(client, server).err(), Some(Error::UntrustedRoot));
    let (mut client, server) = configs(Kind::Ed25519);
    client.now = 4_000_000_000;
    assert_eq!(
        connect(client, server).err(),
        Some(Error::CertificateExpired)
    );
    // An IP address is checked in the certificate but never sent as SNI.
    let (mut client, server) = configs(Kind::Ed25519);
    client.server_name = "127.0.0.1".into();
    let (client, server) = connect(client, server).unwrap();
    assert_eq!(server.server_name(), None);
    assert_eq!(client.server_name(), None);
}

#[test]
fn hello_retry_request() {
    for suite in Suite::ALL {
        let (mut client, mut server) = configs(Kind::P384);
        client.suites = vec![suite];
        server.groups = vec![GROUP_SECP256R1];
        let (mut client, mut server) = connect(client, server).unwrap();
        assert!(client.retried() && server.retried());
        assert_eq!(client.group(), Some(GROUP_SECP256R1));
        exchange(&mut client, &mut server, 5);
    }
    let (mut client, mut server) = configs(Kind::Ed25519);
    client.groups = vec![GROUP_X25519];
    server.groups = vec![GROUP_SECP256R1];
    assert_eq!(connect(client, server).err(), Some(Error::Unsupported));
}

fn ticket(client: ClientConfig, server: ServerConfig) -> (Session, Connection) {
    let (mut client, server) = connect(client, server).unwrap();
    (client.take_session().expect("NewSessionTicket"), server)
}

#[test]
fn ticket_resumption_with_fresh_key_exchange() {
    for suite in Suite::ALL {
        for retry in [false, true] {
            let (mut client, server) = configs(Kind::Ed25519);
            client.suites = vec![suite];
            let (session, _) = ticket(client.clone(), server.clone());
            assert_eq!(session.server_name(), NAME);
            client.session = Some(session);
            client.random = [11; 32];
            client.x25519 = scalar(12);
            let mut server = server;
            server.random = [13; 32];
            if retry {
                server.groups = vec![GROUP_SECP256R1];
            }
            let (mut client, mut server) = connect(client, server).unwrap();
            assert!(client.resumed() && server.resumed(), "{suite:?} {retry}");
            assert_eq!(client.retried(), retry);
            // The identity proved in the first handshake is retained.
            assert!(client.peer_certificate().is_some());
            exchange(&mut client, &mut server, 40);
            assert!(client.take_session().is_some(), "a new ticket");
        }
    }
}

#[test]
fn resumption_keeps_the_client_identity() {
    let (identity, root) = client_identity(Kind::Ed25519);
    let (mut client, mut server) = configs(Kind::Ed25519);
    client.identity = Some(identity.clone());
    server.client_auth = Some(ClientAuth {
        roots: vec![root],
        required: true,
    });
    let (session, _) = ticket(client.clone(), server.clone());
    client.session = Some(session);
    client.identity = None;
    let (client, resumed) = connect(client, server).unwrap();
    assert!(client.resumed());
    assert_eq!(
        resumed.peer_certificate().unwrap().der,
        identity.certificates[0].der
    );
}

#[test]
fn unusable_tickets_fall_back_to_a_full_handshake() {
    let (client, server) = configs(Kind::Ed25519);
    let (session, _) = ticket(client.clone(), server.clone());
    let resume = |edit: &dyn Fn(&mut ClientConfig, &mut ServerConfig)| {
        let (mut client, mut server) = (client.clone(), server.clone());
        client.session = Some(session.clone());
        edit(&mut client, &mut server);
        connect(client, server).unwrap().0.resumed()
    };
    assert!(resume(&|_, _| {}));
    assert!(!resume(&|_, server| server.ticket_key = Some([10; 32])));
    assert!(!resume(&|_, server| server.ticket_key = None));
    // Lifetime is 7200 seconds, on either side.
    assert!(!resume(&|client, _| client.now = NOW + 7200));
    assert!(!resume(&|_, server| server.now = NOW + 7200));
    assert!(!resume(&|_, server| server.now = NOW - 1));
    assert!(!resume(&|client, _| client.server_name = "localhost".into()));
}

/// Split `flight` into records.
fn records(mut flight: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    while !flight.is_empty() {
        let length = 5 + usize::from(u16::from_be_bytes([flight[3], flight[4]]));
        out.push(flight[..length].to_vec());
        flight = &flight[length..];
    }
    out
}

#[test]
fn a_wrong_binder_ends_the_handshake() {
    let (client, server) = configs(Kind::Ed25519);
    let (session, _) = ticket(client.clone(), server.clone());
    let mut resuming = client;
    resuming.session = Some(session);
    let (_, hello) = Connection::client(resuming).unwrap();
    let mut forged = hello.clone();
    *forged.last_mut().unwrap() ^= 1;
    let mut honest = Connection::server(server.clone()).unwrap();
    assert!(honest.handshake(&hello).is_ok());
    let mut server = Connection::server(server).unwrap();
    assert_eq!(server.handshake(&forged), Err(Error::BadDigest));
    assert_eq!(server.take_alert().unwrap(), [21, 3, 3, 0, 2, 2, 51]);
}

#[test]
fn key_updates_in_both_directions() {
    let (client, server) = configs(Kind::Ed25519);
    let (mut client, mut server) = connect(client, server).unwrap();
    for round in 0..3 {
        // Without a request only the sender's keys change.
        let update = client.update_keys(false).unwrap();
        let result = server.decrypt(&update).unwrap();
        assert!(result.post_handshake && result.output.is_empty());
        exchange(&mut client, &mut server, round + 1);
        // With a request the peer answers and changes its own keys.
        let update = server.update_keys(true).unwrap();
        let result = client.decrypt(&update).unwrap();
        assert!(result.post_handshake && !result.output.is_empty());
        let answer = server.decrypt(&result.output).unwrap();
        assert!(answer.post_handshake && answer.output.is_empty());
        exchange(&mut client, &mut server, round + 2);
    }
    // `handshake` processes a post-handshake record as well.
    let update = client.update_keys(true).unwrap();
    let result = server.handshake(&update).unwrap();
    assert!(result.complete && !result.output.is_empty());
    client.handshake(&result.output).unwrap();
    exchange(&mut client, &mut server, 9);

    // Records are ordered: a KeyUpdate cannot overtake the data sent before it,
    // and once processed that data cannot be replayed.
    let old = client.encrypt(b"before").unwrap();
    let update = client.update_keys(false).unwrap();
    assert_eq!(server.clone().decrypt(&update), Err(Error::BadDigest));
    assert_eq!(server.decrypt(&old).unwrap().plaintext, b"before");
    server.decrypt(&update).unwrap();
    assert_eq!(server.decrypt(&old), Err(Error::BadDigest));
}

#[test]
fn close_notify() {
    let (client, server) = configs(Kind::Ed25519);
    let (mut client, mut server) = connect(client, server).unwrap();
    let close = client.close().unwrap();
    assert_eq!(client.encrypt(b"x"), Err(Error::Closed));
    assert_eq!(client.close(), Err(Error::Closed));
    assert!(server.decrypt(&close).unwrap().closed);
    assert_eq!(server.decrypt(&close), Err(Error::Closed));
    // The other direction stays usable until it closes too.
    let data = server.encrypt(b"last words").unwrap();
    assert_eq!(client.decrypt(&data).unwrap().plaintext, b"last words");
    let close = server.close().unwrap();
    assert!(client.decrypt(&close).unwrap().closed);
}

#[test]
fn altered_replayed_and_truncated_application_records() {
    let (client, server) = configs(Kind::Ed25519);
    let (mut client, server) = connect(client, server).unwrap();
    let record = client.encrypt(b"authentic").unwrap();
    for end in 0..record.len() {
        assert_eq!(
            server.clone().decrypt(&record[..end]),
            Err(Error::IncompleteMessage)
        );
    }
    for at in 0..record.len() {
        let mut forged = record.clone();
        forged[at] ^= 1;
        let result = server.clone().decrypt(&forged);
        assert!(result.is_err(), "octet {at}");
    }
    let mut server = server;
    server.decrypt(&record).unwrap();
    assert_eq!(server.decrypt(&record), Err(Error::BadDigest));
    // A failed connection stays failed and reports bad_record_mac once.
    assert_eq!(server.encrypt(b"x"), Err(Error::Closed));
    let alert = server.take_alert().unwrap();
    assert_eq!(client.decrypt(&alert), Err(Error::PeerAlert(20)));
}

#[test]
fn every_altered_handshake_octet_is_refused() {
    let (client, server) = configs(Kind::Ed25519);
    let (start, hello) = Connection::client(client).unwrap();
    let server = Connection::server(server).unwrap();
    let mut flight_server = server.clone();
    let flight = flight_server.handshake(&hello).unwrap().output;
    // The transcript binds every ClientHello octet: the server may accept an
    // altered one, but the client then cannot open the server's flight.
    for at in 5..hello.len() {
        let mut forged = hello.clone();
        forged[at] ^= 0x40;
        let mut server = server.clone();
        if let Ok(result) = server.handshake(&forged) {
            let mut client = start.clone();
            let outcome = client.handshake(&result.output);
            assert!(!client.is_complete(), "ClientHello octet {at}: {outcome:?}");
        }
    }
    let parts = records(&flight);
    assert!(
        parts.len() >= 3,
        "ServerHello, CCS and the encrypted flight"
    );
    for at in 0..flight.len() {
        // The record version of a plaintext record is ignored (RFC 8446 5.1).
        if at == 2 || at == parts[0].len() + 2 {
            continue;
        }
        let mut forged = flight.clone();
        forged[at] ^= 0x40;
        let mut client = start.clone();
        let outcome = client.handshake(&forged);
        assert!(
            !client.is_complete(),
            "server flight octet {at}: {outcome:?}"
        );
    }
    // The unaltered flight completes, and the client's answer is checked too.
    let mut client = start.clone();
    let answer = client.handshake(&flight).unwrap().output;
    for at in 0..answer.len() {
        let mut forged = answer.clone();
        forged[at] ^= 0x40;
        let mut server = flight_server.clone();
        let outcome = server.handshake(&forged);
        let ignored_version = at == 1 || at == 2;
        assert!(
            ignored_version || !server.is_complete(),
            "client flight octet {at}: {outcome:?}"
        );
    }
}

#[test]
fn handshake_messages_may_straddle_records_and_arrive_in_pieces() {
    let (client, server) = configs(Kind::Ed25519);
    let (mut client, hello) = Connection::client(client).unwrap();
    let mut server = Connection::server(server).unwrap();
    for end in 0..hello.len() {
        assert_eq!(
            server.handshake(&hello[..end]),
            Err(Error::IncompleteMessage)
        );
    }
    let mut fragments = Vec::new();
    for chunk in hello[5..].chunks(31) {
        fragments.extend_from_slice(&[22, 3, 1, 0, chunk.len() as u8]);
        fragments.extend_from_slice(chunk);
    }
    let flight = server.handshake(&fragments).unwrap().output;
    let mut sent = Vec::new();
    for record in records(&flight) {
        let result = client.handshake(&record).unwrap();
        assert_eq!(result.consumed, record.len());
        sent.extend(result.output);
    }
    assert!(client.is_complete());
    for record in records(&sent) {
        server.handshake(&record).unwrap();
    }
    assert!(server.is_complete());
}

/// A TLS 1.2 ServerHello with the given random.
fn legacy_server_hello(random: [u8; 32]) -> Vec<u8> {
    let mut body = vec![3, 3];
    body.extend(random);
    body.extend([0, 0xc0, 0x2b, 0, 0, 5, 0xff, 1, 0, 1, 0]);
    let mut record = vec![22, 3, 3, 0, body.len() as u8 + 4, 2, 0, 0, body.len() as u8];
    record.extend(body);
    record
}

#[test]
fn downgrade_sentinel() {
    for (tail, expected) in [
        (*b"DOWNGRD\x01", Error::Downgrade),
        (*b"DOWNGRD\x00", Error::Downgrade),
        (*b"ordinary", Error::Unsupported),
    ] {
        let mut random = [8; 32];
        random[24..].copy_from_slice(&tail);
        let (client, _) = configs(Kind::Ed25519);
        let (mut client, _) = Connection::client(client).unwrap();
        assert_eq!(
            client.handshake(&legacy_server_hello(random)),
            Err(expected)
        );
        let alert = client.take_alert().unwrap();
        let description = if expected == Error::Downgrade { 47 } else { 40 };
        assert_eq!(alert, [21, 3, 3, 0, 2, 2, description]);
    }
}

#[test]
fn messages_out_of_order_are_unexpected() {
    let (client, server) = configs(Kind::Ed25519);
    let (mut client, hello) = Connection::client(client).unwrap();
    let mut server = Connection::server(server).unwrap();
    // A client does not accept a ClientHello, nor a server data before one.
    assert_eq!(client.handshake(&hello), Err(Error::InvalidState));
    assert_eq!(
        server.handshake(&[23, 3, 3, 0, 1, 0]),
        Err(Error::InvalidState)
    );
    let (_, other) = configs(Kind::Ed25519);
    let mut server = Connection::server(other).unwrap();
    assert_eq!(
        server.handshake(&[20, 3, 3, 0, 1, 1]),
        Err(Error::InvalidState)
    );
}

#[test]
fn identity_and_key_must_match() {
    let (_, mut server) = configs(Kind::Ed25519);
    server.identity.key = SigningKey::Ed25519([1; 32]);
    assert_eq!(Connection::server(server).err(), Some(Error::InvalidKey));
}

/// Reproducible pseudo-random octets.
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> usize {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as usize
    }
}

#[test]
fn arbitrary_handshake_input_returns_without_panicking() {
    let (client, server) = configs(Kind::Ed25519);
    let (client, hello) = Connection::client(client).unwrap();
    let server = Connection::server(server).unwrap();
    let mut noise = Noise(0x5845_4e4f);
    for round in 0..2000 {
        // Random bodies behind a valid record and handshake header.
        let length = noise.next() % 300;
        let kind = [1, 2, 4, 8, 11, 13, 15, 20, 24][round % 9];
        let mut message = vec![kind, 0, (length >> 8) as u8, length as u8];
        message.extend((0..length).map(|_| noise.next() as u8));
        let mut record = vec![22, 3, 3, (message.len() >> 8) as u8, message.len() as u8];
        record.extend(&message);
        assert!(server.clone().handshake(&record).is_err());
        assert!(client.clone().handshake(&record).is_err());

        // Several random octets changed inside a real ClientHello, so that
        // length fields and extension bodies disagree.
        let mut forged = hello.clone();
        for _ in 0..1 + round % 4 {
            let at = 9 + noise.next() % (forged.len() - 9);
            forged[at] = noise.next() as u8;
        }
        let _ = server.clone().handshake(&forged);
    }
}
