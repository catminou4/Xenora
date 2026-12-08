// SPDX-License-Identifier: GPL-3.0-or-later
//! Ed25519 and P-384 X.509 chains written by the independent Python generator
//! `fixtures/pki/modern.py` (also checked there against OpenSSL 3).
use xenora_tls::Error;
use xenora_tls::der::Reader;
use xenora_tls::pk::{self, HashAlgorithm, PublicKey, SignatureAlgorithm, SigningKey};
use xenora_tls::x509::{Certificate, Purpose, verify_chain};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../fixtures/pki/", $name)).as_slice()
    };
}

const NOW: i64 = 1_796_428_800;

fn parse(der: &[u8]) -> Certificate {
    Certificate::parse(der).unwrap()
}

fn chains() -> [(
    Certificate,
    Certificate,
    Certificate,
    SigningKey,
    SigningKey,
); 2] {
    let seed = |bytes: &[u8]| SigningKey::Ed25519(bytes.try_into().unwrap());
    let scalar = |bytes: &[u8]| SigningKey::P384(bytes.try_into().unwrap());
    [
        (
            parse(fixture!("ed25519-root.der")),
            parse(fixture!("ed25519-server.der")),
            parse(fixture!("ed25519-client.der")),
            seed(fixture!("ed25519-server.key")),
            seed(fixture!("ed25519-client.key")),
        ),
        (
            parse(fixture!("p384-root.der")),
            parse(fixture!("p384-server.der")),
            parse(fixture!("p384-client.der")),
            scalar(fixture!("p384-server.key")),
            scalar(fixture!("p384-client.key")),
        ),
    ]
}

#[test]
fn modern_chains_verify_with_their_purpose_only() {
    for (root, server, client, server_key, client_key) in chains() {
        let roots = [root];
        verify_chain(
            &server,
            &[],
            &roots,
            NOW,
            Purpose::ServerAuth,
            Some("xenora.local"),
        )
        .unwrap();
        verify_chain(&client, &[], &roots, NOW, Purpose::ClientAuth, None).unwrap();
        assert_eq!(
            verify_chain(&client, &[], &roots, NOW, Purpose::ServerAuth, None).unwrap_err(),
            Error::InvalidUsage
        );
        assert_eq!(
            verify_chain(
                &server,
                &[],
                &roots,
                NOW,
                Purpose::ServerAuth,
                Some("other.local")
            )
            .unwrap_err(),
            Error::WrongPrincipal
        );
        assert!(pk::key_pair_matches(&server.public_key, &server_key));
        assert!(pk::key_pair_matches(&client.public_key, &client_key));
        assert!(!pk::key_pair_matches(&server.public_key, &client_key));
    }
}

#[test]
fn a_changed_certificate_signature_is_refused() {
    for (root, server, ..) in chains() {
        let mut der = server.der.clone();
        *der.last_mut().unwrap() ^= 1;
        let forged = parse(&der);
        assert_eq!(
            verify_chain(&forged, &[], &[root], NOW, Purpose::ServerAuth, None).unwrap_err(),
            Error::InvalidSignature
        );
    }
}

#[test]
fn ed25519_key_algorithm_takes_no_parameters() {
    let certificate = parse(fixture!("ed25519-server.der"));
    let PublicKey::Ed25519(public) = certificate.public_key else {
        panic!("expected an Ed25519 key");
    };
    // Rebuild the certificate with a NULL in the SubjectPublicKeyInfo
    // algorithm, adjusting the three enclosing lengths.
    let plain: &[u8] = &[0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70];
    let with_null: &[u8] = &[
        0x30, 0x2c, 0x30, 0x07, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x05, 0x00,
    ];
    let at = certificate
        .der
        .windows(plain.len())
        .position(|window| window == plain)
        .unwrap();
    let mut der = certificate.der.clone();
    der.splice(at..at + plain.len(), with_null.iter().copied());
    for offset in [0, 4] {
        assert_eq!(der[offset + 1], 0x82);
        let length = u16::from_be_bytes([der[offset + 2], der[offset + 3]]) + 2;
        der[offset + 2..offset + 4].copy_from_slice(&length.to_be_bytes());
    }
    assert_eq!(Certificate::parse(&der).unwrap_err(), Error::InvalidDer);
    assert_eq!(public.len(), 32);
}

#[test]
fn ecdsa_signatures_must_be_canonical_der() {
    for (public, secret) in [
        (
            parse(fixture!("p384-server.der")).public_key,
            SigningKey::P384(fixture!("p384-server.key").try_into().unwrap()),
        ),
        (
            parse(fixture!("server.der")).public_key,
            SigningKey::P256(fixture!("server-p256.key").try_into().unwrap()),
        ),
    ] {
        let algorithm = SignatureAlgorithm::Ecdsa(HashAlgorithm::Sha384);
        let signature = pk::sign(&secret, algorithm, b"canonical").unwrap();
        pk::verify(&public, algorithm, b"canonical", &signature).unwrap();
        // A long-form length for a short sequence is BER, not DER.
        let mut long = vec![0x30, 0x81];
        long.extend_from_slice(&signature[1..]);
        // A redundant leading zero on the first integer.
        let mut outer = Reader::new(&signature);
        let mut pair = Reader::new(outer.expect(0x30).unwrap().value);
        let r = pair.expect(2).unwrap().value;
        let s = pair.expect(2).unwrap().encoded;
        let mut padded = vec![2, r.len() as u8 + 1, 0];
        padded.extend_from_slice(r);
        padded.extend_from_slice(s);
        let mut redundant = vec![0x30, padded.len() as u8];
        redundant.extend(padded);
        let mut trailing = signature.clone();
        trailing.push(0);
        for forged in [long, redundant, trailing] {
            assert_eq!(
                pk::verify(&public, algorithm, b"canonical", &forged),
                Err(Error::InvalidSignature)
            );
        }
    }
}

#[test]
fn rsa_pss_signing_verifies_with_the_public_key() {
    let certificate = parse(fixture!("server-rsa.der"));
    let mut outer = Reader::new(fixture!("server-rsa.key"));
    let mut fields = Reader::new(outer.expect(0x30).unwrap().value);
    fields.expect(2).unwrap();
    let modulus = xenora_tls::der::unsigned_integer(fields.expect(2).unwrap().value)
        .unwrap()
        .to_vec();
    fields.expect(2).unwrap();
    let private_exponent = xenora_tls::der::unsigned_integer(fields.expect(2).unwrap().value)
        .unwrap()
        .to_vec();
    let key = SigningKey::Rsa {
        modulus,
        private_exponent,
    };
    assert!(pk::key_pair_matches(&certificate.public_key, &key));
    for hash in [
        HashAlgorithm::Sha256,
        HashAlgorithm::Sha384,
        HashAlgorithm::Sha512,
    ] {
        let algorithm = SignatureAlgorithm::RsaPss(hash);
        let signature = pk::sign(&key, algorithm, b"probabilistic").unwrap();
        pk::verify(
            &certificate.public_key,
            algorithm,
            b"probabilistic",
            &signature,
        )
        .unwrap();
        assert_eq!(
            pk::verify(&certificate.public_key, algorithm, b"other", &signature),
            Err(Error::InvalidSignature)
        );
    }
}
