// SPDX-License-Identifier: GPL-3.0-or-later

//! PE-bound checks for the bounded AES-GCM CNG path. Ciphertext and tag
//! expectations are the published NIST GCM specification test cases (McGrew
//! and Viega), also mirrored by OpenSSL's `evpciph_aes_common.txt`; they are
//! not values produced by Xenora.

mod support;

use support::{Guest, SCRATCH};

const BCRYPT: &str = "bcrypt.dll";
const IMPORTS: &[(&str, &str)] = &[
    (BCRYPT, "BCryptOpenAlgorithmProvider"),
    (BCRYPT, "BCryptSetProperty"),
    (BCRYPT, "BCryptGenerateSymmetricKey"),
    (BCRYPT, "BCryptEncrypt"),
    (BCRYPT, "BCryptDecrypt"),
    (BCRYPT, "BCryptDestroyKey"),
    (BCRYPT, "BCryptGetProperty"),
    (BCRYPT, "BCryptCloseAlgorithmProvider"),
];

const STATUS_SUCCESS: u64 = 0;
const STATUS_INVALID_HANDLE: u64 = 0xC000_0008;
const STATUS_INVALID_PARAMETER: u64 = 0xC000_000D;
const STATUS_BUFFER_TOO_SMALL: u64 = 0xC000_0023;
const STATUS_NOT_SUPPORTED: u64 = 0xC000_00BB;
const STATUS_AUTH_TAG_MISMATCH: u64 = 0xC000_A002;

const ALGORITHM: u64 = SCRATCH + 0x20;
const PROPERTY: u64 = SCRATCH + 0x60;
const MODE: u64 = SCRATCH + 0xC0;
const HANDLE_OUT: u64 = SCRATCH + 0x140;
const KEY_OUT: u64 = SCRATCH + 0x148;
const RESULT_LEN: u64 = SCRATCH + 0x150;
const SECRET: u64 = SCRATCH + 0x180;
const NONCE: u64 = SCRATCH + 0x1C0;
const AAD: u64 = SCRATCH + 0x200;
const TAG: u64 = SCRATCH + 0x240;
const INPUT: u64 = SCRATCH + 0x280;
const OUTPUT: u64 = SCRATCH + 0x2C0;
const AUTH: u64 = SCRATCH + 0x600;
const OBJECT: u64 = SCRATCH + 0x700;
const KEY_OBJECT_BYTES: u32 = 512;

const AUTH_INFO_BYTES: u32 = 88;
const AUTH_INFO_VERSION: u32 = 1;

fn wide(guest: &mut Guest, address: u64, text: &str) {
    let bytes: Vec<_> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    guest.memory.write_bytes(address, &bytes).unwrap();
}

fn read(guest: &Guest, address: u64, len: usize) -> Vec<u8> {
    let mut bytes = vec![0; len];
    guest.memory.read_bytes(address, &mut bytes).unwrap();
    bytes
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn bytes(hex_text: &str) -> Vec<u8> {
    assert!(hex_text.len().is_multiple_of(2), "even hex length");
    (0..hex_text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex_text[index..index + 2], 16).unwrap())
        .collect()
}

fn open(guest: &mut Guest, algorithm: &str) -> u64 {
    wide(guest, ALGORITHM, algorithm);
    assert_eq!(
        guest.call(
            "BCryptOpenAlgorithmProvider",
            &[HANDLE_OUT, ALGORITHM, 0, 0]
        ),
        STATUS_SUCCESS
    );
    guest.u64_at(HANDLE_OUT)
}

fn set_chaining_mode(guest: &mut Guest, provider: u64, mode: &str) -> u64 {
    wide(guest, PROPERTY, "ChainingMode");
    wide(guest, MODE, mode);
    let length = ((mode.encode_utf16().count() + 1) * 2) as u64;
    guest.call("BCryptSetProperty", &[provider, PROPERTY, MODE, length, 0])
}

fn generate_key(guest: &mut Guest, provider: u64, secret: &[u8], object: u64, length: u32) -> u64 {
    guest.memory.write_bytes(SECRET, secret).unwrap();
    assert_eq!(
        guest.call(
            "BCryptGenerateSymmetricKey",
            &[
                provider,
                KEY_OUT,
                object,
                u64::from(length),
                SECRET,
                secret.len() as u64,
                0,
            ]
        ),
        STATUS_SUCCESS
    );
    guest.u64_at(KEY_OUT)
}

fn gcm_key(guest: &mut Guest, algorithm: &str, secret: &[u8]) -> u64 {
    let provider = open(guest, algorithm);
    assert_eq!(
        set_chaining_mode(guest, provider, "ChainingModeGCM"),
        STATUS_SUCCESS
    );
    generate_key(guest, provider, secret, 0, 0)
}

fn clear_auth_info(guest: &mut Guest) {
    guest
        .memory
        .write_bytes(AUTH, &vec![0u8; AUTH_INFO_BYTES as usize])
        .unwrap();
}

fn auth_info(guest: &mut Guest, nonce: &[u8], aad: &[u8], tag: u64, tag_length: u32) {
    clear_auth_info(guest);
    guest.memory.write_bytes(NONCE, nonce).unwrap();
    if !aad.is_empty() {
        guest.memory.write_bytes(AAD, aad).unwrap();
    }
    let write_u32 = |guest: &mut Guest, offset: u64, value: u32| {
        guest.memory.write_u32(AUTH + offset, value).unwrap();
    };
    let write_u64 = |guest: &mut Guest, offset: u64, value: u64| {
        guest.memory.write_u64(AUTH + offset, value).unwrap();
    };
    write_u32(guest, 0, AUTH_INFO_BYTES);
    write_u32(guest, 4, AUTH_INFO_VERSION);
    write_u64(guest, 8, NONCE);
    write_u32(guest, 16, nonce.len() as u32);
    if !aad.is_empty() {
        write_u64(guest, 24, AAD);
        write_u32(guest, 32, aad.len() as u32);
    }
    write_u64(guest, 40, tag);
    write_u32(guest, 48, tag_length);
}

fn encrypt(guest: &mut Guest, key: u64, plaintext: &[u8], aad: &[u8], nonce: &[u8]) -> u64 {
    auth_info(guest, nonce, aad, TAG, 16);
    if !plaintext.is_empty() {
        guest.memory.write_bytes(INPUT, plaintext).unwrap();
    }
    guest
        .memory
        .write_bytes(OUTPUT, &vec![0xAAu8; plaintext.len().max(1)])
        .unwrap();
    guest.call(
        "BCryptEncrypt",
        &[
            key,
            if plaintext.is_empty() { 0 } else { INPUT },
            plaintext.len() as u64,
            AUTH,
            0,
            0,
            OUTPUT,
            0x100,
            RESULT_LEN,
            0,
        ],
    )
}

fn decrypt(
    guest: &mut Guest,
    key: u64,
    ciphertext: &[u8],
    aad: &[u8],
    nonce: &[u8],
    tag: &[u8],
) -> u64 {
    auth_info(guest, nonce, aad, TAG, 16);
    guest.memory.write_bytes(TAG, tag).unwrap();
    if !ciphertext.is_empty() {
        guest.memory.write_bytes(INPUT, ciphertext).unwrap();
    }
    guest
        .memory
        .write_bytes(OUTPUT, &vec![0xAAu8; ciphertext.len().max(1)])
        .unwrap();
    guest.call(
        "BCryptDecrypt",
        &[
            key,
            if ciphertext.is_empty() { 0 } else { INPUT },
            ciphertext.len() as u64,
            AUTH,
            0,
            0,
            OUTPUT,
            0x100,
            RESULT_LEN,
            0,
        ],
    )
}

#[allow(clippy::too_many_arguments)] // One published vector per call.
fn assert_vector(
    guest: &mut Guest,
    algorithm: &str,
    secret_hex: &str,
    nonce_hex: &str,
    aad_hex: &str,
    plaintext_hex: &str,
    ciphertext_hex: &str,
    tag_hex: &str,
) {
    let secret = bytes(secret_hex);
    let nonce = bytes(nonce_hex);
    let aad = bytes(aad_hex);
    let plaintext = bytes(plaintext_hex);
    let expected_ciphertext = bytes(ciphertext_hex);
    let expected_tag = bytes(tag_hex);
    let key = gcm_key(guest, algorithm, &secret);

    let status = encrypt(guest, key, &plaintext, &aad, &nonce);
    assert_eq!(status, STATUS_SUCCESS, "{algorithm} encrypt");
    assert_eq!(
        hex(&read(guest, OUTPUT, plaintext.len())),
        ciphertext_hex,
        "{algorithm} ciphertext"
    );
    assert_eq!(hex(&read(guest, TAG, 16)), tag_hex, "{algorithm} tag");
    assert_eq!(
        guest.u32_at(RESULT_LEN) as usize,
        plaintext.len(),
        "{algorithm} result length"
    );

    let status = decrypt(
        guest,
        key,
        &expected_ciphertext,
        &aad,
        &nonce,
        &expected_tag,
    );
    assert_eq!(status, STATUS_SUCCESS, "{algorithm} decrypt");
    assert_eq!(
        hex(&read(guest, OUTPUT, plaintext.len())),
        plaintext_hex,
        "{algorithm} plaintext"
    );

    assert_eq!(guest.call("BCryptDestroyKey", &[key]), STATUS_SUCCESS);
}

#[test]
fn bcrypt_aes_gcm_matches_published_nist_vectors() {
    let mut guest = Guest::new(IMPORTS, &[]);

    // GCM specification test cases 1 and 2 (AES-128).
    assert_vector(
        &mut guest,
        "AES",
        "00000000000000000000000000000000",
        "000000000000000000000000",
        "",
        "",
        "",
        "58e2fccefa7e3061367f1d57a4e7455a",
    );
    assert_vector(
        &mut guest,
        "AES",
        "00000000000000000000000000000000",
        "000000000000000000000000",
        "",
        "00000000000000000000000000000000",
        "0388dace60b6a392f328c2b971b2fe78",
        "ab6e47d42cec13bdf53a67b21257bddf",
    );

    // Test cases 3 and 4 (AES-128 with and without authenticated data).
    assert_vector(
        &mut guest,
        "AES",
        "feffe9928665731c6d6a8f9467308308",
        "cafebabefacedbaddecaf888",
        "",
        "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255",
        "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091473f5985",
        "4d5c2af327cd64a62cf35abd2ba6fab4",
    );
    assert_vector(
        &mut guest,
        "AES",
        "feffe9928665731c6d6a8f9467308308",
        "cafebabefacedbaddecaf888",
        "feedfacedeadbeeffeedfacedeadbeefabaddad2",
        "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091",
        "5bc94fbc3221a5db94fae95ae7121a47",
    );

    // Test cases 8 and 15/16 (AES-192 and AES-256).
    assert_vector(
        &mut guest,
        "AES",
        "000000000000000000000000000000000000000000000000",
        "000000000000000000000000",
        "",
        "00000000000000000000000000000000",
        "98e7247c07f0fe411c267e4384b0f600",
        "2ff58d80033927ab8ef4d4587514f0fb",
    );
    assert_vector(
        &mut guest,
        "AES",
        "feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308",
        "cafebabefacedbaddecaf888",
        "",
        "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255",
        "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662898015ad",
        "b094dac5d93471bdec1a502270e3cc6c",
    );
    assert_vector(
        &mut guest,
        "AES",
        "feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308",
        "cafebabefacedbaddecaf888",
        "feedfacedeadbeeffeedfacedeadbeefabaddad2",
        "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
        "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662",
        "76fc6ece0f4e1768cddf8853bb2d551b",
    );
}

#[test]
fn bcrypt_aes_gcm_lifecycle_and_size_queries() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let provider = open(&mut guest, "AES");

    // A key created before GCM is selected uses the provider's default CBC
    // mode, which refuses authenticated cipher info.
    let chained = generate_key(
        &mut guest,
        provider,
        &bytes("00000000000000000000000000000000"),
        0,
        0,
    );
    auth_info(&mut guest, &bytes("cafebabefacedbaddecaf888"), &[], TAG, 16);
    assert_eq!(
        guest.call(
            "BCryptEncrypt",
            &[chained, INPUT, 16, AUTH, 0, 0, OUTPUT, 0x100, RESULT_LEN, 0]
        ),
        STATUS_INVALID_PARAMETER
    );
    assert_eq!(guest.call("BCryptDestroyKey", &[chained]), STATUS_SUCCESS);

    wide(&mut guest, PROPERTY, "ObjectLength");
    assert_eq!(
        guest.call(
            "BCryptGetProperty",
            &[provider, PROPERTY, OUTPUT, 4, RESULT_LEN, 0]
        ),
        STATUS_SUCCESS
    );
    assert_eq!(guest.u32_at(RESULT_LEN), 4);
    assert_eq!(guest.u32_at(OUTPUT), KEY_OBJECT_BYTES);

    wide(&mut guest, PROPERTY, "BlockLength");
    assert_eq!(
        guest.call(
            "BCryptGetProperty",
            &[provider, PROPERTY, OUTPUT, 4, RESULT_LEN, 0]
        ),
        STATUS_SUCCESS
    );
    assert_eq!(guest.u32_at(OUTPUT), 16);

    wide(&mut guest, PROPERTY, "AuthTagLength");
    assert_eq!(
        guest.call(
            "BCryptGetProperty",
            &[provider, PROPERTY, OUTPUT, 4, RESULT_LEN, 0]
        ),
        STATUS_SUCCESS
    );
    assert_eq!(guest.u32_at(OUTPUT), 16);

    assert_eq!(
        set_chaining_mode(&mut guest, provider, "ChainingModeGCM"),
        STATUS_SUCCESS
    );
    wide(&mut guest, PROPERTY, "ChainingMode");
    assert_eq!(
        guest.call(
            "BCryptGetProperty",
            &[provider, PROPERTY, OUTPUT, 64, RESULT_LEN, 0]
        ),
        STATUS_SUCCESS
    );
    let mode: Vec<u16> = read(&guest, OUTPUT, guest.u32_at(RESULT_LEN) as usize)
        .chunks(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    assert_eq!(String::from_utf16(&mode).unwrap(), "ChainingModeGCM");

    // A caller-supplied key object must meet the advertised length and is
    // scrubbed when the key is destroyed.
    guest
        .memory
        .write_bytes(SECRET, &bytes("00000000000000000000000000000000"))
        .unwrap();
    assert_eq!(
        guest.call(
            "BCryptGenerateSymmetricKey",
            &[
                provider,
                KEY_OUT,
                OBJECT,
                u64::from(KEY_OBJECT_BYTES - 1),
                SECRET,
                16,
                0
            ]
        ),
        STATUS_BUFFER_TOO_SMALL
    );
    let key = generate_key(
        &mut guest,
        provider,
        &bytes("00000000000000000000000000000000"),
        OBJECT,
        KEY_OBJECT_BYTES,
    );
    assert_eq!(
        u64::from_le_bytes(read(&guest, OBJECT, 8).try_into().unwrap()),
        key
    );
    assert_eq!(guest.call("BCryptDestroyKey", &[key]), STATUS_SUCCESS);
    assert_eq!(
        read(&guest, OBJECT, KEY_OBJECT_BYTES as usize),
        vec![0u8; KEY_OBJECT_BYTES as usize]
    );
    assert_eq!(
        guest.call("BCryptDestroyKey", &[key]),
        STATUS_INVALID_HANDLE
    );

    // Keys outlive the provider handle that created them.
    let provider = open(&mut guest, "AES");
    assert_eq!(
        set_chaining_mode(&mut guest, provider, "ChainingModeGCM"),
        STATUS_SUCCESS
    );
    let key = generate_key(
        &mut guest,
        provider,
        &bytes("feffe9928665731c6d6a8f9467308308"),
        0,
        0,
    );
    assert_eq!(
        guest.call("BCryptCloseAlgorithmProvider", &[provider, 0]),
        STATUS_SUCCESS
    );
    let status = encrypt(
        &mut guest,
        key,
        &bytes("00000000000000000000000000000000"),
        &[],
        &bytes("cafebabefacedbaddecaf888"),
    );
    assert_eq!(status, STATUS_SUCCESS);
    assert_eq!(guest.call("BCryptDestroyKey", &[key]), STATUS_SUCCESS);
}

#[test]
fn bcrypt_aes_gcm_rejects_bad_modes_tags_and_buffers() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let provider = open(&mut guest, "AES");

    for (mode, expected) in [
        ("ChainingModeCBC", STATUS_SUCCESS),
        ("ChainingModeECB", STATUS_SUCCESS),
        ("ChainingModeCFB", STATUS_SUCCESS),
        ("ChainingModeCCM", STATUS_INVALID_PARAMETER),
        ("ChainingModeXYZ", STATUS_INVALID_PARAMETER),
    ] {
        assert_eq!(
            set_chaining_mode(&mut guest, provider, mode),
            expected,
            "{mode}"
        );
    }
    assert_eq!(
        guest.call("BCryptSetProperty", &[provider, PROPERTY, 0, 0, 0]),
        STATUS_INVALID_PARAMETER
    );
    let hash = open(&mut guest, "SHA256");
    assert_eq!(
        set_chaining_mode(&mut guest, hash, "ChainingModeGCM"),
        STATUS_NOT_SUPPORTED
    );

    assert_eq!(
        set_chaining_mode(&mut guest, provider, "ChainingModeGCM"),
        STATUS_SUCCESS
    );
    let key = generate_key(
        &mut guest,
        provider,
        &bytes("feffe9928665731c6d6a8f9467308308"),
        0,
        0,
    );
    let nonce = bytes("cafebabefacedbaddecaf888");
    let plaintext = bytes(
        "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255",
    );
    let ciphertext = bytes(
        "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091473f5985",
    );
    let tag = bytes("4d5c2af327cd64a62cf35abd2ba6fab4");

    assert_eq!(
        decrypt(&mut guest, key, &ciphertext, &[], &nonce, &tag),
        STATUS_SUCCESS
    );
    assert_eq!(read(&guest, OUTPUT, plaintext.len()), plaintext);

    // A flipped tag must fail without publishing plaintext.
    let mut bad_tag = tag.clone();
    bad_tag[0] ^= 0x01;
    auth_info(&mut guest, &nonce, &[], TAG, 16);
    guest.memory.write_bytes(TAG, &bad_tag).unwrap();
    guest.memory.write_bytes(INPUT, &ciphertext).unwrap();
    guest
        .memory
        .write_bytes(OUTPUT, &vec![0xAAu8; ciphertext.len()])
        .unwrap();
    assert_eq!(
        guest.call(
            "BCryptDecrypt",
            &[key, INPUT, 64, AUTH, 0, 0, OUTPUT, 0x100, RESULT_LEN, 0]
        ),
        STATUS_AUTH_TAG_MISMATCH
    );
    assert_eq!(read(&guest, OUTPUT, 64), vec![0xAAu8; 64]);

    // A short output fails before any decryption is published.
    auth_info(&mut guest, &nonce, &[], TAG, 16);
    guest.memory.write_bytes(TAG, &tag).unwrap();
    guest.memory.write_bytes(INPUT, &ciphertext).unwrap();
    assert_eq!(
        guest.call(
            "BCryptDecrypt",
            &[key, INPUT, 64, AUTH, 0, 0, OUTPUT, 8, RESULT_LEN, 0]
        ),
        STATUS_BUFFER_TOO_SMALL
    );

    // A null output answers the required ciphertext size without a tag write.
    auth_info(&mut guest, &nonce, &[], TAG, 16);
    guest.memory.write_bytes(INPUT, &plaintext[..16]).unwrap();
    guest.memory.write_bytes(TAG, &[0u8; 16]).unwrap();
    assert_eq!(
        guest.call(
            "BCryptEncrypt",
            &[key, INPUT, 16, AUTH, 0, 0, 0, 0, RESULT_LEN, 0]
        ),
        STATUS_SUCCESS
    );
    assert_eq!(guest.u32_at(RESULT_LEN), 16);
    assert_eq!(read(&guest, TAG, 16), vec![0u8; 16]);

    // The GCM nonce lives in the authenticated info, not in pbIV.
    auth_info(&mut guest, &nonce, &[], TAG, 16);
    assert_eq!(
        guest.call(
            "BCryptEncrypt",
            &[
                key, INPUT, 16, AUTH, NONCE, 12, OUTPUT, 0x100, RESULT_LEN, 0
            ]
        ),
        STATUS_INVALID_PARAMETER
    );

    // A malformed nonce length, chained flag and block-padding flag fail.
    auth_info(&mut guest, &nonce, &[], TAG, 16);
    guest.memory.write_u32(AUTH + 16, 16).unwrap();
    assert_eq!(
        guest.call(
            "BCryptEncrypt",
            &[key, INPUT, 16, AUTH, 0, 0, OUTPUT, 0x100, RESULT_LEN, 0]
        ),
        STATUS_INVALID_PARAMETER
    );
    auth_info(&mut guest, &nonce, &[], TAG, 16);
    guest.memory.write_u32(AUTH + 80, 2).unwrap();
    assert_eq!(
        guest.call(
            "BCryptEncrypt",
            &[key, INPUT, 16, AUTH, 0, 0, OUTPUT, 0x100, RESULT_LEN, 0]
        ),
        STATUS_NOT_SUPPORTED
    );
    auth_info(&mut guest, &nonce, &[], TAG, 16);
    assert_eq!(
        guest.call(
            "BCryptEncrypt",
            &[key, INPUT, 16, 0, 0, 0, OUTPUT, 0x100, RESULT_LEN, 0]
        ),
        STATUS_NOT_SUPPORTED
    );
    auth_info(&mut guest, &nonce, &[], TAG, 16);
    assert_eq!(
        guest.call(
            "BCryptEncrypt",
            &[key, INPUT, 16, AUTH, 0, 0, OUTPUT, 0x100, RESULT_LEN, 1]
        ),
        STATUS_INVALID_PARAMETER
    );

    // Bad key material and unknown handles fail explicitly.
    guest
        .memory
        .write_bytes(SECRET, &bytes("00000000000000"))
        .unwrap();
    assert_eq!(
        guest.call(
            "BCryptGenerateSymmetricKey",
            &[provider, KEY_OUT, 0, 0, SECRET, 7, 0]
        ),
        STATUS_INVALID_PARAMETER
    );
    assert_ne!(
        generate_key(
            &mut guest,
            provider,
            &bytes("00000000000000000000000000000000"),
            0,
            0
        ),
        0
    );
    assert_ne!(
        generate_key(
            &mut guest,
            provider,
            &bytes("00000000000000000000000000000000"),
            0,
            0
        ),
        0
    );
    assert_eq!(
        guest.call("BCryptDestroyKey", &[0x1234]),
        STATUS_INVALID_HANDLE
    );
    assert_eq!(
        guest.call(
            "BCryptEncrypt",
            &[0x1234, INPUT, 16, AUTH, 0, 0, OUTPUT, 0x100, RESULT_LEN, 0]
        ),
        STATUS_INVALID_HANDLE
    );
}
