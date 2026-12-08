// SPDX-License-Identifier: GPL-3.0-or-later
//! Version selection between the TLS 1.2 and TLS 1.3 engines.
use xenora_tls::Error;
use xenora_tls::negotiate::{Connection, TLS12, TLS13, Versions};
use xenora_tls::pk::SigningKey;
use xenora_tls::tls13::{ClientAuth, ClientConfig, Identity, ServerConfig};
use xenora_tls::x509::Certificate;

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../fixtures/pki/", $name)).as_slice()
    };
}

const NOW: i64 = 1_796_428_800;
const BOTH: Versions = Versions {
    tls12: true,
    tls13: true,
};
const OLD: Versions = Versions {
    tls12: true,
    tls13: false,
};
const NEW: Versions = Versions {
    tls12: false,
    tls13: true,
};

fn scalar(value: u8) -> [u8; 32] {
    let mut output = [0; 32];
    output[31] = value;
    output
}

fn configs() -> (ClientConfig, ServerConfig) {
    let certificate = |der| Certificate::parse(der).unwrap();
    let client = ClientConfig::new(
        "xenora.local",
        vec![certificate(fixture!("root.der"))],
        NOW,
        [1; 32],
        scalar(2),
        scalar(3),
    );
    let identity = Identity {
        certificates: vec![
            certificate(fixture!("server.der")),
            certificate(fixture!("intermediate.der")),
        ],
        key: SigningKey::P256(fixture!("server-p256.key").try_into().unwrap()),
    };
    let server = ServerConfig::new(identity, NOW, [4; 32], scalar(5), scalar(6));
    (client, server)
}

/// Run the handshake; `tamper` alters the first flight.
fn connect(
    client: Versions,
    server: Versions,
    tamper: impl Fn(&mut Vec<u8>),
) -> Result<(Connection, Connection), Error> {
    let (client_config, server_config) = configs();
    let (mut client, mut hello) = Connection::client(client, client_config)?;
    let mut server = Connection::server(server, server_config)?;
    tamper(&mut hello);
    let mut to_server = hello;
    for _ in 0..4 {
        let flight = server.handshake(&to_server)?.output;
        if server.is_complete() && client.is_complete() {
            return Ok((client, server));
        }
        to_server = client.handshake(&flight)?.output;
        if server.is_complete() && client.is_complete() {
            return Ok((client, server));
        }
    }
    panic!("handshake did not finish");
}

#[test]
fn the_highest_common_version_is_used() {
    for (client, server, version) in [
        (BOTH, BOTH, TLS13),
        (NEW, BOTH, TLS13),
        (BOTH, NEW, TLS13),
        (NEW, NEW, TLS13),
        (OLD, BOTH, TLS12),
        (BOTH, OLD, TLS12),
        (OLD, OLD, TLS12),
    ] {
        let (mut a, mut b) = connect(client, server, |_| {}).unwrap();
        assert_eq!(a.version(), Some(version), "{client:?} {server:?}");
        assert_eq!(b.version(), Some(version));
        let record = a.encrypt(b"payload").unwrap();
        assert_eq!(record.len(), 7 + a.header_len() + a.trailer_len());
        assert_eq!(b.decrypt(&record).unwrap().plaintext, b"payload");
        let record = b.close().unwrap();
        assert!(a.decrypt(&record).unwrap().closed);
    }
}

/// Handshake between a client and a TLS 1.2 server, each with its own
/// application protocol list.
fn connect_alpn(
    versions: Versions,
    offered: &[&[u8]],
    accepted: &[&[u8]],
) -> Result<(Connection, Connection), Error> {
    let names = |list: &[&[u8]]| list.iter().map(|name| name.to_vec()).collect::<Vec<_>>();
    let (mut client_config, mut server_config) = configs();
    client_config.alpn = names(offered);
    server_config.alpn = names(accepted);
    let (mut client, mut to_server) = Connection::client(versions, client_config)?;
    let mut server = Connection::server(OLD, server_config)?;
    for _ in 0..4 {
        let flight = server.handshake(&to_server)?.output;
        if server.is_complete() && client.is_complete() {
            return Ok((client, server));
        }
        to_server = client.handshake(&flight)?.output;
        if server.is_complete() && client.is_complete() {
            return Ok((client, server));
        }
    }
    panic!("handshake did not finish");
}

#[test]
fn tls12_negotiates_application_protocols_in_server_order() {
    let one: &[&[u8]] = &[b"h2"];
    // A client for both versions, and one for TLS 1.2 only.
    for versions in [BOTH, OLD] {
        let (client, server) =
            connect_alpn(versions, &[b"http/1.1", b"h2"], &[b"h2", b"http/1.1"]).unwrap();
        assert_eq!(client.version(), Some(TLS12));
        assert_eq!(client.alpn(), Some(b"h2".as_slice()));
        assert_eq!(server.alpn(), Some(b"h2".as_slice()));

        // Either side may leave the extension out; then nothing is selected.
        for (offered, accepted) in [(&[][..], one), (one, &[][..])] {
            let (client, server) = connect_alpn(versions, offered, accepted).unwrap();
            assert_eq!((client.alpn(), server.alpn()), (None, None));
        }

        assert_eq!(
            connect_alpn(versions, &[b"http/1.1"], one).err(),
            Some(Error::NoApplicationProtocol)
        );
    }
}

#[test]
fn versions_without_overlap_fail() {
    assert!(connect(NEW, OLD, |_| {}).is_err());
    assert!(connect(OLD, NEW, |_| {}).is_err());
    let none = Versions {
        tls12: false,
        tls13: false,
    };
    assert!(connect(none, BOTH, |_| {}).is_err());
}

#[test]
fn hiding_supported_versions_is_detected_as_a_downgrade() {
    let tamper = |hello: &mut Vec<u8>| {
        let extension = [0, 0x2b, 0, 5, 4, 3, 4, 3, 3];
        let at = hello
            .windows(extension.len())
            .position(|window| window == extension)
            .unwrap();
        // An unassigned extension type, which the server must ignore.
        hello[at..at + 2].copy_from_slice(&[0x7a, 0x7a]);
    };
    assert_eq!(connect(BOTH, BOTH, tamper).err(), Some(Error::Downgrade));
}

#[test]
fn tls12_cannot_silently_drop_client_authentication() {
    let (_, mut server) = configs();
    server.client_auth = Some(ClientAuth {
        roots: Vec::new(),
        required: true,
    });
    assert_eq!(
        Connection::server(OLD, server).err(),
        Some(Error::Unsupported)
    );
}
