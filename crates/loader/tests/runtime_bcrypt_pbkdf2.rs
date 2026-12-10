// SPDX-License-Identifier: GPL-3.0-or-later

//! PE-bound checks for `BCryptDeriveKeyPBKDF2`. HMAC-SHA1 expectations are the
//! RFC 6070 test vectors and HMAC-SHA-256 expectations those of RFC 7914
//! section 11. Neither publishes an empty password or salt or a SHA-384 or
//! SHA-512 case, so those were computed with CPython 3.12 `hashlib.pbkdf2_hmac`
//! over OpenSSL 3.5.9. None of the expected values was produced by Xenora.

mod support;

use support::{BASE, CODE_RVA, Guest, SCRATCH};

const BCRYPT: &str = "bcrypt.dll";
const IMPORTS: &[(&str, &str)] = &[
    (BCRYPT, "BCryptOpenAlgorithmProvider"),
    (BCRYPT, "BCryptDeriveKeyPBKDF2"),
    (BCRYPT, "BCryptCloseAlgorithmProvider"),
];

const SUCCESS: u64 = 0;
const INVALID_HANDLE: u64 = 0xC000_0008;
const INVALID_PARAMETER: u64 = 0xC000_000D;
const NOT_SUPPORTED: u64 = 0xC000_00BB;
const HMAC_FLAG: u64 = 0x8;

const ALGORITHM: u64 = SCRATCH;
const HANDLE_OUT: u64 = SCRATCH + 0x80;
const PASSWORD: u64 = SCRATCH + 0x100;
const SALT: u64 = SCRATCH + 0x200;
const DERIVED: u64 = SCRATCH + 0x400;
const READ_ONLY: u64 = BASE + CODE_RVA as u64;
const UNMAPPED: u64 = 0xDEAD_0000;
const UNTOUCHED: u8 = 0xAA;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn open(guest: &mut Guest, algorithm: &str, flags: u64) -> u64 {
    let encoded: Vec<_> = algorithm
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    guest.memory.write_bytes(ALGORITHM, &encoded).unwrap();
    assert_eq!(
        guest.call(
            "BCryptOpenAlgorithmProvider",
            &[HANDLE_OUT, ALGORITHM, 0, flags]
        ),
        SUCCESS,
        "{algorithm}"
    );
    guest.u64_at(HANDLE_OUT)
}

/// The nine documented arguments.
#[derive(Clone, Copy)]
struct Call {
    prf: u64,
    password: u64,
    password_length: u64,
    salt: u64,
    salt_length: u64,
    iterations: u64,
    derived: u64,
    derived_length: u64,
    flags: u64,
}

impl Call {
    fn new(
        guest: &mut Guest,
        prf: u64,
        password: &[u8],
        salt: &[u8],
        iterations: u64,
        derived_length: usize,
    ) -> Self {
        guest.memory.write_bytes(PASSWORD, password).unwrap();
        guest.memory.write_bytes(SALT, salt).unwrap();
        Self {
            prf,
            password: PASSWORD,
            password_length: password.len() as u64,
            salt: SALT,
            salt_length: salt.len() as u64,
            iterations,
            derived: DERIVED,
            derived_length: derived_length as u64,
            flags: 0,
        }
    }

    fn run(self, guest: &mut Guest) -> u64 {
        guest
            .memory
            .write_bytes(DERIVED, &[UNTOUCHED; 0x100])
            .unwrap();
        guest.call(
            "BCryptDeriveKeyPBKDF2",
            &[
                self.prf,
                self.password,
                self.password_length,
                self.salt,
                self.salt_length,
                self.iterations,
                self.derived,
                self.derived_length,
                self.flags,
            ],
        )
    }
}

fn assert_derives(
    guest: &mut Guest,
    algorithm: &str,
    password: &[u8],
    salt: &[u8],
    iterations: u64,
    expected: &str,
) {
    let prf = open(guest, algorithm, HMAC_FLAG);
    let length = expected.len() / 2;
    let call = Call::new(guest, prf, password, salt, iterations, length);
    let label = format!("{algorithm} c={iterations} dkLen={length}");
    assert_eq!(call.run(guest), SUCCESS, "{label}");
    let mut output = vec![0; length + 1];
    guest.memory.read_bytes(DERIVED, &mut output).unwrap();
    assert_eq!(hex(&output[..length]), expected, "{label}");
    assert_eq!(output[length], UNTOUCHED, "{label} wrote past the key");
    assert_eq!(
        guest.call("BCryptCloseAlgorithmProvider", &[prf, 0]),
        SUCCESS
    );
}

#[test]
fn pbkdf2_matches_rfc_known_answers() {
    let mut guest = Guest::new(IMPORTS, &[]);
    // RFC 6070 section 2.
    for (password, salt, iterations, expected) in [
        (
            &b"password"[..],
            &b"salt"[..],
            1,
            "0c60c80f961f0e71f3a9b524af6012062fe037a6",
        ),
        (
            b"password",
            b"salt",
            2,
            "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957",
        ),
        (
            b"password",
            b"salt",
            4096,
            "4b007901b765489abead49d926f721d065a429c1",
        ),
        (
            b"passwordPASSWORDpassword",
            b"saltSALTsaltSALTsaltSALTsaltSALTsalt",
            4096,
            "3d2eec4fe41c849b80c8d83662c0e44a8b291a964cf2f07038",
        ),
        (
            b"pass\0word",
            b"sa\0lt",
            4096,
            "56fa6aa75548099dcc37d7f03425e0c3",
        ),
    ] {
        assert_derives(&mut guest, "SHA1", password, salt, iterations, expected);
    }
    // RFC 7914 section 11, both two blocks long.
    assert_derives(
        &mut guest,
        "SHA256",
        b"passwd",
        b"salt",
        1,
        "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc\
         49ca9cccf179b645991664b39d77ef317c71b845b1e30bd509112041d3a19783",
    );
    assert_derives(
        &mut guest,
        "SHA256",
        b"Password",
        b"NaCl",
        80_000,
        "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56\
         a1d425a1225833549adb841b51c9b3176a272bdebba1d078478f62b397f33c8d",
    );
}

#[test]
fn pbkdf2_matches_independent_empty_input_and_wide_digest_answers() {
    let mut guest = Guest::new(IMPORTS, &[]);
    for (algorithm, password, salt, iterations, expected) in [
        (
            "SHA1",
            &b""[..],
            &b""[..],
            1,
            "1e437a1c79d75be61e91141dae20affc4892cc99",
        ),
        (
            "SHA256",
            b"",
            b"",
            1,
            "f7ce0b653d2d72a4108cf5abe912ffdd777616dbbb27a70e8204f3ae2d0f6fad",
        ),
        (
            "SHA256",
            b"",
            b"salt",
            2,
            "62384466264daadc4144018c6bd864648272b34da8980d31521ffcce92ae003b",
        ),
        (
            "SHA256",
            b"password",
            b"",
            2,
            "8bc2f9167a81cdcfad1235cd9047f1136271c1f978fcfcb35e22dbeafa4634f6",
        ),
        (
            "SHA384",
            b"",
            b"",
            1,
            "4bb042a5c28cee6f66f991c717fd770267787e2bb3031eae270d87d63ad99534\
             f70873bfc8f78b914c7134975cfecb24",
        ),
        (
            "SHA512",
            b"",
            b"",
            1,
            "6d2ecbbbfb2e6dcd7056faf9af6aa06eae594391db983279a6bf27e0eb228614\
             3ab0c996f33ca4b667e945829ea693340f2831797324e5f31df18ed171d18c97",
        ),
        // A password longer than the SHA-256 block is hashed by HMAC first.
        (
            "SHA256",
            &[b'x'; 100],
            b"salt",
            3,
            "59bfa49750dd5462ce38370a1e7abe0736ff334cf1c2f0d84f23a03435d660d1",
        ),
        (
            "SHA384",
            b"password",
            b"salt",
            4096,
            "559726be38db125bc85ed7895f6e3cf574c7a01c080c3447db1e8a76764deb3c\
             307b94853fbe424f6488c5f4f12896261d1eb430353c769ee2a77a26fd0a2347\
             a9db0f90bd0de2470dd932475db05e2f63f74043815f4cf0490fa75ed6923186\
             efd3a2d4",
        ),
        (
            "SHA512",
            b"password",
            b"salt",
            4096,
            "d197b1b33db0143e018b12f3d1d1479e6cdebdcc97c5c0f87f6902e072f457b5\
             143f30602641b3d55cd335988cb36b84376060ecd532e039b742a239434af2d5\
             d6883f0be4c24d363b638f4c2f8d917533cd4158937d0b490697a64adadb07f1\
             80c323080a7368033eeadf9e612b2ef76f568bef04f402a227e0895d14105489\
             9f2b44c4da2a67c5ae7f868f4be4d98a3bbc9014e331",
        ),
    ] {
        assert_derives(&mut guest, algorithm, password, salt, iterations, expected);
    }

    // An empty input may be null instead of an empty buffer.
    let prf = open(&mut guest, "SHA256", HMAC_FLAG);
    let mut call = Call::new(&mut guest, prf, b"", b"", 1, 32);
    (call.password, call.salt) = (0, 0);
    assert_eq!(call.run(&mut guest), SUCCESS);
    let mut output = [0; 32];
    guest.memory.read_bytes(DERIVED, &mut output).unwrap();
    assert_eq!(
        hex(&output),
        "f7ce0b653d2d72a4108cf5abe912ffdd777616dbbb27a70e8204f3ae2d0f6fad"
    );
}

/// The remaining RFC 6070 case. It is slow in an unoptimised build; run it
/// with `cargo test --release -- --ignored`.
#[test]
#[ignore = "16777216 iterations; run explicitly in a release build"]
fn pbkdf2_matches_rfc6070_sixteen_million_iterations() {
    let mut guest = Guest::new(IMPORTS, &[]);
    assert_derives(
        &mut guest,
        "SHA1",
        b"password",
        b"salt",
        16_777_216,
        "eefe3d61cd4da4e4e9945b3d6ba2158c2634e984",
    );
}

#[test]
fn pbkdf2_rejects_bad_handles_and_bounds() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let prf = open(&mut guest, "SHA256", HMAC_FLAG);
    let sha1 = open(&mut guest, "SHA1", HMAC_FLAG);
    let unkeyed = open(&mut guest, "SHA256", 0);
    let random = open(&mut guest, "RNG", 0);
    let cipher = open(&mut guest, "AES", 0);
    let md5 = open(&mut guest, "MD5", HMAC_FLAG);
    let closed = open(&mut guest, "SHA512", HMAC_FLAG);
    assert_eq!(
        guest.call("BCryptCloseAlgorithmProvider", &[closed, 0]),
        SUCCESS
    );
    let base = Call::new(&mut guest, prf, b"password", b"salt", 2, 32);

    let refused = |guest: &mut Guest, call: Call, status: u64, why: &str| {
        assert_eq!(call.run(guest), status, "{why}");
        let mut output = [0; 0x100];
        guest.memory.read_bytes(DERIVED, &mut output).unwrap();
        assert_eq!(output, [UNTOUCHED; 0x100], "{why}");
    };

    for (handle, why) in [
        (unkeyed, "provider without the HMAC flag"),
        (random, "random provider"),
        (cipher, "cipher provider"),
        (closed, "closed provider"),
        (0, "null handle"),
        (0x1234, "unknown handle"),
    ] {
        let mut call = base;
        call.prf = handle;
        refused(&mut guest, call, INVALID_HANDLE, why);
    }
    let mut call = base;
    call.prf = md5;
    refused(&mut guest, call, NOT_SUPPORTED, "HMAC-MD5");

    let mut variants = Vec::new();
    for iterations in [0, (1 << 24) + 1, u64::MAX, 1 << 32] {
        let mut call = base;
        call.iterations = iterations;
        variants.push((call, "iteration count"));
    }
    // Two SHA-1 blocks halve the admitted iteration count.
    let mut call = base;
    (call.prf, call.iterations, call.derived_length) = (sha1, (1 << 23) + 1, 40);
    variants.push((call, "iterations times blocks"));
    for derived_length in [0, 65_537, 0xFFFF_FFFF] {
        let mut call = base;
        call.derived_length = derived_length;
        variants.push((call, "derived key length"));
    }
    for derived in [0, UNMAPPED, READ_ONLY] {
        let mut call = base;
        call.derived = derived;
        variants.push((call, "derived key buffer"));
    }
    let mut call = base;
    call.password = 0;
    variants.push((call, "null password with a length"));
    let mut call = base;
    call.salt = 0;
    variants.push((call, "null salt with a length"));
    for length in [0, 8] {
        let mut call = base;
        (call.password, call.password_length) = (UNMAPPED, length);
        variants.push((call, "unreadable password"));
        let mut call = base;
        (call.salt, call.salt_length) = (UNMAPPED, length);
        variants.push((call, "unreadable salt"));
    }
    let mut call = base;
    call.password_length = 65_537;
    variants.push((call, "password above the bound"));
    let mut call = base;
    call.salt_length = 65_537;
    variants.push((call, "salt above the bound"));
    for flags in [1, 8, 0x8000_0000] {
        let mut call = base;
        call.flags = flags;
        variants.push((call, "reserved flags"));
    }
    for (call, why) in variants {
        refused(&mut guest, call, INVALID_PARAMETER, why);
    }

    // A failed call leaves the provider usable.
    assert_eq!(base.run(&mut guest), SUCCESS);
}
