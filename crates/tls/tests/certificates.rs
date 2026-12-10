// SPDX-License-Identifier: GPL-3.0-or-later
use sha2::{Digest, Sha256};
use xenora_tls::Error;
use xenora_tls::pkcs7::{authenticode_digest, verify_signed_data};
use xenora_tls::x509::{Certificate, Purpose, verify_chain};

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!("../../../fixtures/pki/", $name))
    };
}

const NOW: i64 = 1_796_428_800;

fn cert(bytes: &[u8]) -> Certificate {
    Certificate::parse(bytes).expect("fixture certificate")
}

#[test]
fn validates_explicit_anchor_chain_and_hostname() {
    let root = cert(fixture!("root.der"));
    let intermediate = cert(fixture!("intermediate.der"));
    for leaf in [
        fixture!("server.der").as_slice(),
        fixture!("server-rsa.der").as_slice(),
    ] {
        let leaf = cert(leaf);
        let chain = verify_chain(
            &leaf,
            std::slice::from_ref(&intermediate),
            std::slice::from_ref(&root),
            NOW,
            Purpose::ServerAuth,
            Some("XENORA.LOCAL"),
        )
        .expect("valid server chain");
        assert!(leaf.matches_hostname("localhost"));
        assert!(leaf.matches_hostname("hello.example.local"));
        assert!(!leaf.matches_hostname("foo.bar.example.local"));
        assert!(!leaf.matches_hostname("example.local"));
        assert!(leaf.matches_hostname("127.0.0.1"));
        assert!(leaf.matches_hostname("::1"));
        assert!(!leaf.matches_hostname("127.0.0.2"));
        assert_eq!(chain.len(), 3);
        assert_eq!(chain[0].der, leaf.der);
        assert_eq!(chain[1].der, intermediate.der);
        assert_eq!(chain[2].der, root.der);
        assert_eq!(
            verify_chain(
                &leaf,
                std::slice::from_ref(&intermediate),
                std::slice::from_ref(&root),
                NOW,
                Purpose::ServerAuth,
                Some("wrong.local")
            )
            .unwrap_err(),
            Error::WrongPrincipal
        );
        assert_eq!(
            verify_chain(
                &leaf,
                std::slice::from_ref(&intermediate),
                &[],
                NOW,
                Purpose::ServerAuth,
                Some("xenora.local")
            )
            .unwrap_err(),
            Error::UntrustedRoot
        );
    }
}

#[test]
fn rejects_invalid_chains_and_der() {
    let root = cert(fixture!("root.der"));
    let intermediate = cert(fixture!("intermediate.der"));
    let expired = cert(fixture!("expired.der"));
    assert_eq!(
        verify_chain(
            &expired,
            std::slice::from_ref(&intermediate),
            std::slice::from_ref(&root),
            NOW,
            Purpose::ServerAuth,
            None
        )
        .unwrap_err(),
        Error::CertificateExpired
    );
    let wrong = cert(fixture!("wrong-san.der"));
    assert_eq!(
        verify_chain(
            &wrong,
            std::slice::from_ref(&intermediate),
            std::slice::from_ref(&root),
            NOW,
            Purpose::ServerAuth,
            Some("xenora.local")
        )
        .unwrap_err(),
        Error::WrongPrincipal
    );
    let bad_ca = cert(fixture!("bad-ca.der"));
    let bad = cert(fixture!("bad-ca-leaf.der"));
    assert_eq!(
        verify_chain(
            &bad,
            &[bad_ca],
            std::slice::from_ref(&root),
            NOW,
            Purpose::ServerAuth,
            None
        )
        .unwrap_err(),
        Error::InvalidUsage
    );
    let untrusted = cert(fixture!("untrusted-root.der"));
    let leaf = cert(fixture!("untrusted-leaf.der"));
    assert_eq!(
        verify_chain(
            &leaf,
            &[untrusted],
            std::slice::from_ref(&root),
            NOW,
            Purpose::ServerAuth,
            None
        )
        .unwrap_err(),
        Error::UntrustedRoot
    );
    let mut tampered = fixture!("server.der").to_vec();
    let tail = tampered.last_mut().unwrap();
    *tail ^= 1;
    let tampered = cert(&tampered);
    assert!(
        verify_chain(
            &tampered,
            &[intermediate],
            &[root],
            NOW,
            Purpose::ServerAuth,
            None
        )
        .is_err()
    );
    let der = fixture!("server.der");
    for len in 0..der.len() {
        assert!(
            Certificate::parse(&der[..len]).is_err(),
            "accepted {len}-byte truncation"
        );
    }
    let mut indefinite = der.to_vec();
    indefinite[1] = 0x80;
    assert_eq!(
        Certificate::parse(&indefinite).unwrap_err(),
        Error::InvalidDer
    );
}

#[test]
fn verifies_embedded_and_detached_signed_data() {
    let roots = [cert(fixture!("root.der"))];
    let expected = fixture!("message.bin");
    let signed = verify_signed_data(
        fixture!("encapsulated.p7"),
        None,
        &roots,
        NOW,
        Purpose::CodeSigning,
    )
    .unwrap();
    assert_eq!(signed.content, expected);
    assert_eq!(signed.chain.len(), 3);
    let detached = verify_signed_data(
        fixture!("detached.p7"),
        Some(expected),
        &roots,
        NOW,
        Purpose::CodeSigning,
    )
    .unwrap();
    assert_eq!(detached.content, expected);
    assert!(
        verify_signed_data(
            fixture!("detached.p7"),
            Some(b"modified"),
            &roots,
            NOW,
            Purpose::CodeSigning
        )
        .is_err()
    );
    assert!(
        verify_signed_data(
            fixture!("encapsulated.p7"),
            None,
            &roots,
            NOW,
            Purpose::ServerAuth
        )
        .is_err()
    );
}

#[test]
fn hashes_pe_sections_and_overlay_but_excludes_security_fields() {
    // Minimal PE32+ layout with one section, an overlay and a terminal
    // certificate table. Independently assemble the exact hashed byte ranges.
    let mut pe = vec![0u8; 0x430];
    pe[..2].copy_from_slice(b"MZ");
    pe[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    pe[0x80..0x84].copy_from_slice(b"PE\0\0");
    pe[0x86..0x88].copy_from_slice(&1u16.to_le_bytes());
    pe[0x94..0x96].copy_from_slice(&240u16.to_le_bytes());
    pe[0x98..0x9a].copy_from_slice(&0x20bu16.to_le_bytes());
    pe[0xd4..0xd8].copy_from_slice(&0x200u32.to_le_bytes());
    pe[0x104..0x108].copy_from_slice(&16u32.to_le_bytes());
    pe[0x128..0x12c].copy_from_slice(&0x420u32.to_le_bytes());
    pe[0x12c..0x130].copy_from_slice(&16u32.to_le_bytes());
    pe[0x198..0x19c].copy_from_slice(&0x200u32.to_le_bytes());
    pe[0x19c..0x1a0].copy_from_slice(&0x200u32.to_le_bytes());
    pe[0x200..0x400].fill(0x55);
    pe[0x400..0x420].fill(0x66);
    pe[0x420..].fill(0x77);
    let hashed = [&pe[..0xd8], &pe[0xdc..0x128], &pe[0x130..0x420]].concat();
    let expected: [u8; 32] = Sha256::digest(&hashed).into();
    assert_eq!(authenticode_digest(&pe).unwrap(), expected);
    pe[0xd8] ^= 1;
    pe[0x422] ^= 1;
    assert_eq!(authenticode_digest(&pe).unwrap(), expected);
    pe[0x201] ^= 1;
    assert_ne!(authenticode_digest(&pe).unwrap(), expected);
    for len in 0..0x200 {
        assert!(authenticode_digest(&pe[..len]).is_err());
    }
}
