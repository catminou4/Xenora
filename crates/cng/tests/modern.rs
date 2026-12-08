// SPDX-License-Identifier: GPL-3.0-or-later
//! Published vectors for ChaCha20-Poly1305, XChaCha20-Poly1305 and Ed25519:
//! RFC 8439, draft-irtf-cfrg-xchacha-03, RFC 8032 and Project Wycheproof (see
//! `wycheproof/README.md`). Agreement with these vectors does not establish
//! side-channel resistance or agreement with any Windows implementation.
use xenora_cng::{Curve, EcKey, Error, Hash, chacha, curve25519, ed25519, pkcs8};

fn hex(text: &str) -> Vec<u8> {
    if text == "-" {
        return Vec::new();
    }
    let digits: Vec<u8> = text
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    assert!(digits.len().is_multiple_of(2));
    digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

const SUNSCREEN: &[u8] = b"Ladies and Gentlemen of the class of '99: \
If I could offer you only one tip for the future, sunscreen would be it.";

fn range(first: u8, len: usize) -> Vec<u8> {
    (0..len).map(|i| first + i as u8).collect()
}

#[test]
fn rfc8439_block_and_aead_vectors() {
    // Section 2.3.2.
    let key: [u8; 32] = range(0, 32).try_into().unwrap();
    let nonce = [0, 0, 0, 9, 0, 0, 0, 0x4a, 0, 0, 0, 0];
    assert_eq!(
        chacha::block(&key, 1, &nonce).to_vec(),
        hex(
            "10f1e7e4d13b5915500fdd1fa32071c4c7d1f4c733c068030422aa9ac3d46c4e
             d2826446079faa0914c2d705d98b02a2b5129cd1de164eb9cbd083e8a2503c4e"
        )
    );
    // Section 2.5.2.
    let key: [u8; 32] = hex("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b")
        .try_into()
        .unwrap();
    assert_eq!(
        chacha::poly1305(&key, b"Cryptographic Forum Research Group")
            .unwrap()
            .to_vec(),
        hex("a8061dc1305136c6c22b8baf0c0127a9")
    );
    // Section 2.8.2.
    let key = range(0x80, 32);
    let nonce = hex("070000004041424344454647");
    let aad = hex("50515253c0c1c2c3c4c5c6c7");
    let expected = hex(
        "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6
         3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36
         92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc
         3ff4def08e4b7a9de576d26586cec64b6116
         1ae10b594f09e26a7e902ecbd0600691",
    );
    let sealed = chacha::seal(&key, &nonce, &aad, SUNSCREEN).unwrap();
    assert_eq!(sealed, expected);
    assert_eq!(
        chacha::open(&key, &nonce, &aad, &sealed).unwrap(),
        SUNSCREEN
    );
}

#[test]
fn rfc8439_appendix_a5_decryption() {
    let key = hex("1c9240a5eb55d38af333888604f6b5f0473917c1402b80099dca5cbc207075c0");
    let nonce = hex("000000000102030405060708");
    let aad = hex("f33388860000000000004e91");
    let sealed = hex(
        "64a0861575861af460f062c79be643bd5e805cfd345cf389f108670ac76c8cb2
         4c6cfc18755d43eea09ee94e382d26b0bdb7b73c321b0100d4f03b7f355894cf
         332f830e710b97ce98c8a84abd0b948114ad176e008d33bd60f982b1ff37c855
         9797a06ef4f0ef61c186324e2b3506383606907b6a7c02b0f9f6157b53c867e4
         b9166c767b804d46a59b5216cde7a4e99040c5a40433225ee282a1b0a06c523e
         af4534d7f83fa1155b0047718cbc546a0d072b04b3564eea1b422273f548271a
         0bb2316053fa76991955ebd63159434ecebb4e466dae5a1073a6727627097a10
         49e617d91d361094fa68f0ff77987130305beaba2eda04df997b714d6c6f2c29
         a6ad5cb4022b02709b
         eead9d67890cbb22392336fea1851f38",
    );
    let plain = chacha::open(&key, &nonce, &aad, &sealed).unwrap();
    assert!(plain.starts_with(b"Internet-Drafts are draft documents valid"));
    assert_eq!(plain.len(), 265);
}

#[test]
fn xchacha_draft_vectors() {
    // draft-irtf-cfrg-xchacha-03 section 2.2.1.
    let key: [u8; 32] = range(0, 32).try_into().unwrap();
    let nonce = [
        0, 0, 0, 9, 0, 0, 0, 0x4a, 0, 0, 0, 0, 0x31, 0x41, 0x59, 0x27,
    ];
    assert_eq!(
        chacha::hchacha20(&key, &nonce).to_vec(),
        hex("82413b4227b27bfed30e42508a877d73a0f9e4d58a74a853c12ec41326d3ecdc")
    );
    // Appendix A.3.1.
    let key = range(0x80, 32);
    let nonce = range(0x40, 24);
    let aad = hex("50515253c0c1c2c3c4c5c6c7");
    let expected = hex(
        "bd6d179d3e83d43b9576579493c0e939572a1700252bfaccbed2902c21396cbb
         731c7f1b0b4aa6440bf3a82f4eda7e39ae64c6708c54c216cb96b72e1213b452
         2f8c9ba40db5d945b11b69b982c1bb9e3f3fac2bc369488f76b2383565d3fff9
         21f9664c97637da9768812f615c68b13b52e
         c0875924c1c7987947deafd8780acf49",
    );
    let sealed = chacha::xseal(&key, &nonce, &aad, SUNSCREEN).unwrap();
    assert_eq!(sealed, expected);
    assert_eq!(
        chacha::xopen(&key, &nonce, &aad, &sealed).unwrap(),
        SUNSCREEN
    );
}

type Cipher = fn(&[u8], &[u8], &[u8], &[u8]) -> Result<Vec<u8>, Error>;

/// Every truncation and every single-bit change of one 910-byte sealed message,
/// plus one changed associated-data bit and one changed nonce bit, for each of
/// the two constructions: 2 x 8,192 refused inputs.
#[test]
fn sixteen_thousand_corruptions_and_truncations_are_refused() {
    let variants: [(Cipher, Cipher, usize); 2] = [
        (chacha::seal, chacha::open, chacha::NONCE_LEN),
        (chacha::xseal, chacha::xopen, chacha::XNONCE_LEN),
    ];
    let mut refused = 0usize;
    for (seal, open, nonce_len) in variants {
        let key = range(1, 32);
        let nonce = range(2, nonce_len);
        let aad = range(3, 13);
        let plain: Vec<u8> = (0..894u32).map(|i| (i * 7 + 1) as u8).collect();
        let sealed = seal(&key, &nonce, &aad, &plain).unwrap();
        assert_eq!(sealed.len(), 910);
        assert_eq!(open(&key, &nonce, &aad, &sealed).unwrap(), plain);
        let mut refuse = |nonce: &[u8], aad: &[u8], input: &[u8]| {
            assert_eq!(
                open(&key, nonce, aad, input),
                Err(Error::AuthenticationFailed)
            );
            refused += 1;
        };
        for length in 0..sealed.len() {
            refuse(&nonce, &aad, &sealed[..length]);
        }
        let mut changed = sealed.clone();
        for index in 0..sealed.len() {
            for bit in 0..8 {
                changed[index] ^= 1 << bit;
                refuse(&nonce, &aad, &changed);
                changed[index] ^= 1 << bit;
            }
        }
        let mut other_aad = aad.clone();
        other_aad[0] ^= 1;
        refuse(&nonce, &other_aad, &sealed);
        let mut other_nonce = nonce.clone();
        other_nonce[nonce_len - 1] ^= 0x80;
        refuse(&other_nonce, &aad, &sealed);
    }
    assert_eq!(refused, 16_384);
}

#[test]
fn aead_rejects_wrong_widths() {
    assert_eq!(
        chacha::seal(&[0; 31], &[0; 12], &[], &[]),
        Err(Error::InvalidKey)
    );
    assert_eq!(
        chacha::seal(&[0; 32], &[0; 8], &[], &[]),
        Err(Error::InvalidInput)
    );
    assert_eq!(
        chacha::xopen(&[0; 32], &[0; 12], &[], &[0; 16]),
        Err(Error::InvalidInput)
    );
}

#[test]
fn rfc8032_ed25519_vectors() {
    let vectors = [
        (
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            "-",
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155
             5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        ),
        (
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            "72",
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da
             085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        ),
        (
            "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            "af82",
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac
             18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
        ),
        (
            "833fe62409237b9d62ec77587520911e9a759cec1d19755b7da901b96dca3d42",
            "ec172b93ad5e563bf4932c70e1245034c35467ef2efd4d64ebf819683467e2bf",
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            "dc2a4459e7369633a52b1bf277839a00201009a3efbf3ecb69bea2186c26b589
             09351fc9ac90b3ecfdfbc7c66431e0303dca179c138ac17ad9bef1177331a704",
        ),
    ];
    for (seed, public, message, signature) in vectors {
        let (seed, public) = (hex(seed), hex(public));
        let (message, signature) = (hex(message), hex(signature));
        assert_eq!(ed25519::public_key(&seed).unwrap().to_vec(), public);
        assert_eq!(ed25519::sign(&seed, &message).unwrap().to_vec(), signature);
        ed25519::verify(&public, &message, &signature).unwrap();
        let mut other = message.clone();
        other.push(0);
        assert_eq!(
            ed25519::verify(&public, &other, &signature),
            Err(Error::InvalidSignature)
        );
    }
}

struct Row<'a> {
    id: u32,
    result: &'a str,
    flags: &'a str,
    key: &'a str,
    fields: Vec<&'a str>,
}

fn rows(text: &str) -> Vec<Row<'_>> {
    let mut key = "";
    let mut rows = Vec::new();
    for line in text.lines() {
        let mut parts = line.split('\t');
        match parts.next() {
            Some("K") => key = parts.next().unwrap(),
            Some("T") => rows.push(Row {
                id: parts.next().unwrap().parse().unwrap(),
                result: parts.next().unwrap(),
                flags: parts.next().unwrap(),
                key,
                fields: parts.collect(),
            }),
            _ => {}
        }
    }
    rows
}

fn aead_wycheproof(text: &str, nonce_len: usize, seal: Cipher, open: Cipher) -> (usize, usize) {
    let (mut accepted, mut refused) = (0, 0);
    for row in rows(text) {
        let [key, nonce, aad, message, ciphertext, tag] = row.fields[..] else {
            panic!("AEAD row shape");
        };
        let (key, nonce, aad) = (hex(key), hex(nonce), hex(aad));
        let message = hex(message);
        let mut sealed = hex(ciphertext);
        sealed.extend(hex(tag));
        match row.result {
            "valid" => {
                assert_eq!(
                    seal(&key, &nonce, &aad, &message).unwrap(),
                    sealed,
                    "{}",
                    row.id
                );
                assert_eq!(
                    open(&key, &nonce, &aad, &sealed).unwrap(),
                    message,
                    "{}",
                    row.id
                );
                accepted += 1;
            }
            "invalid" => {
                assert!(open(&key, &nonce, &aad, &sealed).is_err(), "{}", row.id);
                if nonce.len() != nonce_len {
                    assert!(seal(&key, &nonce, &aad, &message).is_err(), "{}", row.id);
                }
                refused += 1;
            }
            other => panic!("unexpected AEAD result {other}"),
        }
    }
    (accepted, refused)
}

#[test]
fn wycheproof_chacha_and_xchacha() {
    assert_eq!(
        aead_wycheproof(
            include_str!("wycheproof/chacha20_poly1305_test.tsv"),
            chacha::NONCE_LEN,
            chacha::seal,
            chacha::open
        ),
        (256, 69)
    );
    assert_eq!(
        aead_wycheproof(
            include_str!("wycheproof/xchacha20_poly1305_test.tsv"),
            chacha::XNONCE_LEN,
            chacha::xseal,
            chacha::xopen
        ),
        (246, 69)
    );
}

#[test]
fn wycheproof_ed25519_is_strict() {
    let mut counts = [0usize; 3];
    let mut acceptable_refused = 0;
    for row in rows(include_str!("wycheproof/ed25519_test.tsv")) {
        let [message, signature] = row.fields[..] else {
            panic!("Ed25519 row shape");
        };
        let spki = hex(row.key);
        // RFC 8410 SubjectPublicKeyInfo: a fixed 12-byte prefix and the point.
        assert_eq!(spki[..12], hex("302a300506032b6570032100"));
        let verdict = ed25519::verify(&spki[12..], &hex(message), &hex(signature));
        match row.result {
            "valid" => {
                assert_eq!(verdict, Ok(()), "tcId {}", row.id);
                counts[0] += 1;
            }
            "invalid" => {
                assert!(verdict.is_err(), "tcId {}", row.id);
                counts[1] += 1;
            }
            "acceptable" => {
                if row.flags.contains("SmallOrderPublicKey") {
                    assert!(verdict.is_err(), "small-order key, tcId {}", row.id);
                }
                acceptable_refused += usize::from(verdict.is_err());
                counts[2] += 1;
            }
            other => panic!("unexpected result {other}"),
        }
    }
    assert_eq!(counts, [117, 64, 29]);
    // Every small-order key is refused; mixed-order keys may satisfy the
    // cofactorless equation and are then admitted.
    assert!(acceptable_refused >= 8);
}

#[test]
fn wycheproof_ecdsa_p384_der_is_canonical() {
    let (mut valid, mut invalid) = (0, 0);
    for row in rows(include_str!("wycheproof/ecdsa_secp384r1_sha384_test.tsv")) {
        let [message, signature] = row.fields[..] else {
            panic!("ECDSA row shape");
        };
        let key = match pkcs8::import_spki(&hex(row.key)).unwrap() {
            xenora_cng::Key::Ec(key) if key.curve == Curve::P384 => key,
            _ => panic!("expected a P-384 key"),
        };
        let accepted = p384_der(&key, &hex(message), &hex(signature));
        match row.result {
            "valid" => {
                assert!(accepted, "tcId {}", row.id);
                valid += 1;
            }
            "invalid" => {
                assert!(!accepted, "tcId {} flags {}", row.id, row.flags);
                invalid += 1;
            }
            other => panic!("unexpected result {other}"),
        }
    }
    assert_eq!((valid, invalid), (194, 310));
}

fn p384_der(key: &EcKey, message: &[u8], signature: &[u8]) -> bool {
    xenora_cng::ecc::signature_from_der(Curve::P384, signature).is_ok_and(|fixed| {
        key.verify_digest(&Hash::Sha384.digest(message), &fixed)
            .unwrap_or(false)
    })
}

#[test]
fn wycheproof_x25519_low_order_points_fail_closed() {
    let (mut matched, mut refused) = (0, 0);
    for row in rows(include_str!("wycheproof/x25519_test.tsv")) {
        let [public, private, shared] = row.fields[..] else {
            panic!("X25519 row shape");
        };
        let result = curve25519::x25519(&hex(private), &hex(public));
        if row.flags.contains("ZeroSharedSecret") {
            assert_eq!(result, Err(Error::InvalidKey), "tcId {}", row.id);
            refused += 1;
        } else {
            assert_eq!(result.unwrap(), hex(shared), "tcId {}", row.id);
            matched += 1;
        }
    }
    assert_eq!((matched, refused), (487, 31));
}

/// Differential check against the separate Python implementation in
/// `fixtures/pki/modern.py`, which writes `vectors/modern.txt`.
#[test]
fn python_oracle_vectors() {
    let mut counts = [0usize; 4];
    for line in include_str!("vectors/modern.txt").lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        match fields[..] {
            [
                kind @ ("chacha" | "xchacha"),
                key,
                nonce,
                aad,
                plain,
                sealed,
            ] => {
                let (seal, open): (Cipher, Cipher) = if kind == "chacha" {
                    counts[0] += 1;
                    (chacha::seal, chacha::open)
                } else {
                    counts[1] += 1;
                    (chacha::xseal, chacha::xopen)
                };
                let (key, nonce, aad) = (hex(key), hex(nonce), hex(aad));
                let (plain, sealed) = (hex(plain), hex(sealed));
                assert_eq!(seal(&key, &nonce, &aad, &plain).unwrap(), sealed);
                assert_eq!(open(&key, &nonce, &aad, &sealed).unwrap(), plain);
            }
            ["ed25519", seed, public, message, signature] => {
                let (seed, public) = (hex(seed), hex(public));
                let (message, signature) = (hex(message), hex(signature));
                assert_eq!(ed25519::public_key(&seed).unwrap().to_vec(), public);
                assert_eq!(ed25519::sign(&seed, &message).unwrap().to_vec(), signature);
                ed25519::verify(&public, &message, &signature).unwrap();
                counts[2] += 1;
            }
            ["p384", secret, public, message, signature] => {
                let key = EcKey::from_private(Curve::P384, &hex(secret)).unwrap();
                assert_eq!(key.public, hex(public));
                let digest = Hash::Sha384.digest(&hex(message));
                let fixed = key.sign_digest(Hash::Sha384, &digest).unwrap();
                assert_eq!(
                    xenora_cng::ecc::signature_to_der(Curve::P384, &fixed).unwrap(),
                    hex(signature)
                );
                counts[3] += 1;
            }
            _ => assert!(line.starts_with('#'), "unknown oracle row"),
        }
    }
    assert_eq!(counts, [12, 12, 7, 3]);
}
