// SPDX-License-Identifier: GPL-3.0-or-later

//! PE-bound checks for the CNG AES-ECB, AES-CBC and AES-CFB paths. Unpadded
//! expectations are the example vectors of NIST SP 800-38A appendix F (F.1
//! ECB, F.2 CBC, F.3.7 to F.3.18 CFB8 and CFB128). SP 800-38A publishes no
//! padded example, so the PKCS#7 blocks were computed with the LibreSSL 3.3.6
//! `openssl enc` command. None of the expected values was produced by Xenora.

mod support;

use support::{BASE, CODE_RVA, Guest, SCRATCH};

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

const SUCCESS: u64 = 0;
const INVALID_HANDLE: u64 = 0xC000_0008;
const INVALID_PARAMETER: u64 = 0xC000_000D;
const BUFFER_TOO_SMALL: u64 = 0xC000_0023;
const DATA_ERROR: u64 = 0xC000_003E;
const NOT_SUPPORTED: u64 = 0xC000_00BB;
const INVALID_BUFFER_SIZE: u64 = 0xC000_0206;
const BLOCK_PADDING: u64 = 1;

const ALGORITHM: u64 = SCRATCH;
const PROPERTY: u64 = SCRATCH + 0x40;
const VALUE: u64 = SCRATCH + 0x80;
const HANDLE_OUT: u64 = SCRATCH + 0x100;
const KEY_OUT: u64 = SCRATCH + 0x108;
const RESULT: u64 = SCRATCH + 0x110;
const SECRET: u64 = SCRATCH + 0x120;
const IV: u64 = SCRATCH + 0x150;
const INPUT: u64 = SCRATCH + 0x200;
const OUTPUT: u64 = SCRATCH + 0x300;
const OBJECT: u64 = SCRATCH + 0x800;
/// Mapped readable and executable, never writable.
const READ_ONLY: u64 = BASE + CODE_RVA as u64;
const UNMAPPED: u64 = 0xDEAD_0000;
const UNTOUCHED: u8 = 0xAA;
const RESULT_SENTINEL: u32 = 0x5EED_5EED;

const KEY_128: &str = "2b7e151628aed2a6abf7158809cf4f3c";
const KEY_192: &str = "8e73b0f7da0e6452c810f32b809079e562f8ead2522c6b7b";
const KEY_256: &str = "603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4";
const START_IV: &str = "000102030405060708090a0b0c0d0e0f";
const PLAIN: &str = "6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51\
                     30c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710";
/// The first eighteen plaintext bytes, as used by the CFB8 examples.
const PLAIN_CFB8: &str = "6bc1bee22e409f96e93d7e117393172aae2d";

const ECB_128: &str = "3ad77bb40d7a3660a89ecaf32466ef97f5d3d58503b9699de785895a96fdbaaf\
                       43b1cd7f598ece23881b00e3ed0306887b0c785e27e8ad3f8223207104725dd4";
const ECB_192: &str = "bd334f1d6e45f25ff712a214571fa5cc974104846d0ad3ad7734ecb3ecee4eef\
                       ef7afd2270e2e60adce0ba2face6444e9a4b41ba738d6c72fb16691603c18e0e";
const ECB_256: &str = "f3eed1bdb5d2a03c064b5a7e3db181f8591ccb10d410ed26dc5ba74a31362870\
                       b6ed21b99ca6f4f9f153e7b1beafed1d23304b7a39f9f3ff067d8d8f9e24ecc7";
const CBC_128: &str = "7649abac8119b246cee98e9b12e9197d5086cb9b507219ee95db113a917678b2\
                       73bed6b8e3c1743b7116e69e222295163ff1caa1681fac09120eca307586e1a7";
const CBC_192: &str = "4f021db243bc633d7178183a9fa071e8b4d9ada9ad7dedf4e5e738763f69145a\
                       571b242012fb7ae07fa9baac3df102e008b0e27988598881d920a9e64f5615cd";
const CBC_256: &str = "f58c4c04d6e5f1ba779eabfb5f7bfbd69cfc4e967edb808d679f777bc6702c7d\
                       39f23369a9d9bacfa530e26304231461b2eb05e2c39be9fcda6c19078c6a9d1b";
const CFB128_128: &str = "3b3fd92eb72dad20333449f8e83cfb4ac8a64537a0b3a93fcde3cdad9f1ce58b\
                          26751f67a3cbb140b1808cf187a4f4dfc04b05357c5d1c0eeac4c66f9ff7f2e6";
const CFB128_192: &str = "cdc80d6fddf18cab34c25909c99a417467ce7f7f81173621961a2b70171d3d7a\
                          2e1e8a1dd59b88b1c8e60fed1efac4c9c05f9f9ca9834fa042ae8fba584b09ff";
const CFB128_256: &str = "dc7e84bfda79164b7ecd8486985d386039ffed143b28b1c832113c6331e5407b\
                          df10132415e54b92a13ed0a8267ae2f975a385741ab9cef82031623d55b1e471";
const CFB8_128: &str = "3b79424c9c0dd436bace9e0ed4586a4f32b9";
const CFB8_192: &str = "cda2521ef0a905ca44cd057cbf0d47a0678a";
const CFB8_256: &str = "dc1f1a8520a64db55fcc8ac554844e889700";

fn bytes(text: &str) -> Vec<u8> {
    assert!(text.len().is_multiple_of(2), "even hex length");
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
        .collect()
}

fn read(guest: &Guest, address: u64, length: usize) -> Vec<u8> {
    let mut bytes = vec![0; length];
    guest.memory.read_bytes(address, &mut bytes).unwrap();
    bytes
}

fn put(guest: &mut Guest, address: u64, bytes: &[u8]) {
    guest.memory.write_bytes(address, bytes).unwrap();
}

fn wide(guest: &mut Guest, address: u64, text: &str) -> u64 {
    let encoded: Vec<_> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    put(guest, address, &encoded);
    encoded.len() as u64
}

fn open(guest: &mut Guest) -> u64 {
    wide(guest, ALGORITHM, "AES");
    assert_eq!(
        guest.call(
            "BCryptOpenAlgorithmProvider",
            &[HANDLE_OUT, ALGORITHM, 0, 0]
        ),
        SUCCESS
    );
    guest.u64_at(HANDLE_OUT)
}

fn set_mode(guest: &mut Guest, handle: u64, mode: &str) -> u64 {
    wide(guest, PROPERTY, "ChainingMode");
    let length = wide(guest, VALUE, mode);
    guest.call("BCryptSetProperty", &[handle, PROPERTY, VALUE, length, 0])
}

fn set_segment(guest: &mut Guest, handle: u64, segment: u32) -> u64 {
    wide(guest, PROPERTY, "MessageBlockLength");
    put(guest, VALUE, &segment.to_le_bytes());
    guest.call("BCryptSetProperty", &[handle, PROPERTY, VALUE, 4, 0])
}

fn generate(guest: &mut Guest, provider: u64, secret: &str, object: u64) -> u64 {
    let secret = bytes(secret);
    put(guest, SECRET, &secret);
    let object_length = if object == 0 { 0 } else { 512 };
    assert_eq!(
        guest.call(
            "BCryptGenerateSymmetricKey",
            &[
                provider,
                KEY_OUT,
                object,
                object_length,
                SECRET,
                secret.len() as u64,
                0
            ]
        ),
        SUCCESS
    );
    guest.u64_at(KEY_OUT)
}

/// A key in `mode`; `segment` selects full-block CFB when it is 16.
fn key(guest: &mut Guest, mode: &str, secret: &str, segment: Option<u32>) -> u64 {
    let provider = open(guest);
    assert_eq!(set_mode(guest, provider, mode), SUCCESS, "{mode}");
    let key = generate(guest, provider, secret, 0);
    if let Some(segment) = segment {
        assert_eq!(set_segment(guest, key, segment), SUCCESS);
    }
    assert_eq!(
        guest.call("BCryptCloseAlgorithmProvider", &[provider, 0]),
        SUCCESS
    );
    key
}

/// Raw `BCryptEncrypt` or `BCryptDecrypt` arguments, with the output buffer
/// and `pcbResult` preloaded with sentinels.
#[derive(Clone, Copy)]
struct Call {
    key: u64,
    input: u64,
    input_length: u64,
    padding: u64,
    iv: u64,
    iv_length: u64,
    output: u64,
    output_length: u64,
    result: u64,
    flags: u64,
}

impl Call {
    fn new(guest: &mut Guest, key: u64, data: &[u8], iv: bool) -> Self {
        put(guest, INPUT, data);
        Self {
            key,
            input: INPUT,
            input_length: data.len() as u64,
            padding: 0,
            iv: if iv { IV } else { 0 },
            iv_length: if iv { 16 } else { 0 },
            output: OUTPUT,
            output_length: 0x100,
            result: RESULT,
            flags: 0,
        }
    }

    fn run(self, guest: &mut Guest, symbol: &str) -> u64 {
        put(guest, OUTPUT, &[UNTOUCHED; 0x100]);
        guest.memory.write_u32(RESULT, RESULT_SENTINEL).unwrap();
        self.run_keeping_buffers(guest, symbol)
    }

    fn run_keeping_buffers(self, guest: &mut Guest, symbol: &str) -> u64 {
        guest.call(
            symbol,
            &[
                self.key,
                self.input,
                self.input_length,
                self.padding,
                self.iv,
                self.iv_length,
                self.output,
                self.output_length,
                self.result,
                self.flags,
            ],
        )
    }
}

/// Process `data` in the given piece sizes, carrying `pbIV` from call to call.
fn run_pieces(
    guest: &mut Guest,
    symbol: &str,
    key: u64,
    data: &[u8],
    pieces: &[usize],
    iv: bool,
) -> Vec<u8> {
    assert_eq!(pieces.iter().sum::<usize>(), data.len());
    if iv {
        put(guest, IV, &bytes(START_IV));
    }
    let mut output = Vec::new();
    let mut offset = 0;
    for &length in pieces {
        let call = Call::new(guest, key, &data[offset..offset + length], iv);
        assert_eq!(call.run(guest, symbol), SUCCESS, "{symbol} at {offset}");
        assert_eq!(guest.u32_at(RESULT) as usize, length);
        output.extend(read(guest, OUTPUT, length));
        assert_eq!(read(guest, OUTPUT + length as u64, 1), [UNTOUCHED]);
        offset += length;
    }
    output
}

/// The chaining value both directions leave in `pbIV`: the last sixteen bytes
/// of the initialization vector followed by the ciphertext.
fn register_after(ciphertext: &[u8]) -> Vec<u8> {
    let mut stream = bytes(START_IV);
    stream.extend_from_slice(ciphertext);
    stream.split_off(stream.len() - 16)
}

#[test]
fn aes_modes_match_sp800_38a_vectors() {
    let whole: &[usize] = &[64];
    let blocks: &[usize] = &[16, 32, 16];
    let cases = [
        ("ChainingModeECB", None, KEY_128, PLAIN, ECB_128),
        ("ChainingModeECB", None, KEY_192, PLAIN, ECB_192),
        ("ChainingModeECB", None, KEY_256, PLAIN, ECB_256),
        ("ChainingModeCBC", None, KEY_128, PLAIN, CBC_128),
        ("ChainingModeCBC", None, KEY_192, PLAIN, CBC_192),
        ("ChainingModeCBC", None, KEY_256, PLAIN, CBC_256),
        ("ChainingModeCFB", Some(16), KEY_128, PLAIN, CFB128_128),
        ("ChainingModeCFB", Some(16), KEY_192, PLAIN, CFB128_192),
        ("ChainingModeCFB", Some(16), KEY_256, PLAIN, CFB128_256),
        ("ChainingModeCFB", None, KEY_128, PLAIN_CFB8, CFB8_128),
        ("ChainingModeCFB", None, KEY_192, PLAIN_CFB8, CFB8_192),
        ("ChainingModeCFB", None, KEY_256, PLAIN_CFB8, CFB8_256),
    ];
    let mut guest = Guest::new(IMPORTS, &[]);
    for (mode, segment, secret, plaintext, ciphertext) in cases {
        let plaintext = bytes(plaintext);
        let ciphertext = bytes(ciphertext);
        let uses_iv = mode != "ChainingModeECB";
        let key = key(&mut guest, mode, secret, segment);
        let eighteen = plaintext.len() == 18;
        let splits: [&[usize]; 2] = if eighteen {
            [&[18], &[5, 1, 12]]
        } else {
            [whole, blocks]
        };
        for pieces in splits {
            for (symbol, input, expected) in [
                ("BCryptEncrypt", &plaintext, &ciphertext),
                ("BCryptDecrypt", &ciphertext, &plaintext),
            ] {
                let output = run_pieces(&mut guest, symbol, key, input, pieces, uses_iv);
                assert_eq!(&output, expected, "{mode} {secret} {symbol} {pieces:?}");
                if uses_iv {
                    assert_eq!(
                        read(&guest, IV, 16),
                        register_after(&ciphertext),
                        "{mode} {secret} {symbol} chaining value"
                    );
                }
            }
        }
        assert_eq!(guest.call("BCryptDestroyKey", &[key]), SUCCESS);
    }

    // The CFB8 register after five segments is the published input block of
    // segment six (F.3.7).
    let key = key(&mut guest, "ChainingModeCFB", KEY_128, None);
    run_pieces(
        &mut guest,
        "BCryptEncrypt",
        key,
        &bytes(PLAIN_CFB8)[..5],
        &[5],
        true,
    );
    assert_eq!(
        read(&guest, IV, 16),
        bytes("05060708090a0b0c0d0e0f3b79424c9c")
    );
}

#[test]
fn block_padding_round_trips_and_rejects_corruption() {
    // (mode, key, plaintext length, ciphertext after the unpadded NIST prefix)
    let full = |prefix: &str, last: &str| format!("{prefix}{last}");
    let cases = [
        (
            "ChainingModeCBC",
            KEY_128,
            64,
            full(CBC_128, "8cb82807230e1321d3fae00d18cc2012"),
        ),
        (
            "ChainingModeCBC",
            KEY_192,
            64,
            full(CBC_192, "612ccd79224b350935d45dd6a98f8176"),
        ),
        (
            "ChainingModeCBC",
            KEY_256,
            64,
            full(CBC_256, "3f461796d6b0d6b2e0c2a72b4d80e644"),
        ),
        (
            "ChainingModeECB",
            KEY_128,
            64,
            full(ECB_128, "a254be88e037ddd9d79fb6411c3f9df8"),
        ),
        (
            "ChainingModeECB",
            KEY_192,
            64,
            full(ECB_192, "daa0af074bd8083c8a32d4fc563c55cc"),
        ),
        (
            "ChainingModeECB",
            KEY_256,
            64,
            full(ECB_256, "4c45dfb3b3b484ec35b0512dc8c1c4d6"),
        ),
        (
            "ChainingModeCBC",
            KEY_128,
            0,
            "c84af0b613435d5d9182801a9bd9320b".to_owned(),
        ),
        (
            "ChainingModeCBC",
            KEY_128,
            1,
            "2a7a633fad54e2146edcef80c59eebc6".to_owned(),
        ),
        (
            "ChainingModeCBC",
            KEY_128,
            15,
            "9be1e579d107a136c031b645a88da750".to_owned(),
        ),
        (
            "ChainingModeCBC",
            KEY_128,
            16,
            full(&CBC_128[..32], "8964e0b149c10b7b682e6e39aaeb731c"),
        ),
        (
            "ChainingModeCBC",
            KEY_128,
            17,
            full(&CBC_128[..32], "34d2d260173113008c28112c77668c86"),
        ),
        (
            "ChainingModeECB",
            KEY_128,
            5,
            "790e590db5ea2ef841186c2224f092d7".to_owned(),
        ),
    ];
    let mut guest = Guest::new(IMPORTS, &[]);
    for (mode, secret, length, ciphertext) in cases {
        let label = format!("{mode} {secret} {length}");
        let plaintext = bytes(PLAIN)[..length].to_vec();
        let ciphertext = bytes(&ciphertext);
        let uses_iv = mode != "ChainingModeECB";
        let key = key(&mut guest, mode, secret, None);
        let final_iv = register_after(&ciphertext);

        for (symbol, input, expected) in [
            ("BCryptEncrypt", &plaintext, &ciphertext),
            ("BCryptDecrypt", &ciphertext, &plaintext),
        ] {
            put(&mut guest, IV, &bytes(START_IV));
            let mut call = Call::new(&mut guest, key, input, uses_iv);
            call.flags = BLOCK_PADDING;

            // Size query: the exact length, with nothing else changed.
            let mut query = call;
            query.output = 0;
            query.output_length = 0;
            assert_eq!(query.run(&mut guest, symbol), SUCCESS, "{label} {symbol}");
            assert_eq!(guest.u32_at(RESULT) as usize, expected.len(), "{label}");
            assert_eq!(read(&guest, IV, 16), bytes(START_IV), "{label}");

            if !expected.is_empty() {
                let mut short = call;
                short.output_length = expected.len() as u64 - 1;
                assert_eq!(short.run(&mut guest, symbol), BUFFER_TOO_SMALL, "{label}");
                assert_eq!(read(&guest, OUTPUT, 0x100), [UNTOUCHED; 0x100]);
                assert_eq!(read(&guest, IV, 16), bytes(START_IV));
                assert_eq!(guest.u32_at(RESULT), RESULT_SENTINEL);
            }

            call.output_length = expected.len() as u64;
            assert_eq!(call.run(&mut guest, symbol), SUCCESS, "{label} {symbol}");
            assert_eq!(guest.u32_at(RESULT) as usize, expected.len(), "{label}");
            assert_eq!(&read(&guest, OUTPUT, expected.len()), expected, "{label}");
            assert_eq!(
                read(&guest, OUTPUT + expected.len() as u64, 1),
                [UNTOUCHED],
                "{label} {symbol} wrote past the result"
            );
            let iv_after = if uses_iv {
                final_iv.clone()
            } else {
                bytes(START_IV)
            };
            assert_eq!(read(&guest, IV, 16), iv_after, "{label} {symbol}");

            // The same buffer may serve as input and output.
            put(&mut guest, IV, &bytes(START_IV));
            put(&mut guest, INPUT, input);
            call.output = INPUT;
            call.output_length = 0x100;
            assert_eq!(call.run_keeping_buffers(&mut guest, symbol), SUCCESS);
            assert_eq!(&read(&guest, INPUT, expected.len()), expected, "{label}");
        }
        assert_eq!(guest.call("BCryptDestroyKey", &[key]), SUCCESS);
    }

    // A message split across calls, padded only on the last one.
    let key = key(&mut guest, "ChainingModeCBC", KEY_128, None);
    let plaintext = bytes(PLAIN);
    let expected = bytes(&format!("{CBC_128}8cb82807230e1321d3fae00d18cc2012"));
    let mut output = run_pieces(
        &mut guest,
        "BCryptEncrypt",
        key,
        &plaintext[..48],
        &[16, 32],
        true,
    );
    let mut last = Call::new(&mut guest, key, &plaintext[48..], true);
    last.flags = BLOCK_PADDING;
    assert_eq!(last.run(&mut guest, "BCryptEncrypt"), SUCCESS);
    output.extend(read(&guest, OUTPUT, guest.u32_at(RESULT) as usize));
    assert_eq!(output, expected);
    let mut output = run_pieces(
        &mut guest,
        "BCryptDecrypt",
        key,
        &expected[..48],
        &[48],
        true,
    );
    let mut last = Call::new(&mut guest, key, &expected[48..], true);
    last.flags = BLOCK_PADDING;
    assert_eq!(last.run(&mut guest, "BCryptDecrypt"), SUCCESS);
    output.extend(read(&guest, OUTPUT, guest.u32_at(RESULT) as usize));
    assert_eq!(output, plaintext);

    // In CBC, flipping a bit of the previous ciphertext block flips the same
    // bit of the final plaintext block, which is sixteen bytes of 0x10 here.
    // The flips give a count above sixteen, a zero count and a wrong filler.
    for (position, flip) in [(63usize, 0x01u8), (63, 0x10), (48, 0x01), (62, 0x80)] {
        let mut corrupt = expected.clone();
        corrupt[position] ^= flip;
        put(&mut guest, IV, &bytes(START_IV));
        let mut call = Call::new(&mut guest, key, &corrupt, true);
        call.flags = BLOCK_PADDING;
        for size_query in [false, true] {
            let mut call = call;
            if size_query {
                call.output = 0;
            }
            assert_eq!(
                call.run(&mut guest, "BCryptDecrypt"),
                DATA_ERROR,
                "byte {position} flipped by {flip:#x}"
            );
            assert_eq!(read(&guest, OUTPUT, 0x100), [UNTOUCHED; 0x100]);
            assert_eq!(read(&guest, IV, 16), bytes(START_IV));
            assert_eq!(guest.u32_at(RESULT), RESULT_SENTINEL);
        }
    }
}

#[test]
fn aes_cipher_arguments_are_checked_before_any_guest_write() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let cbc = key(&mut guest, "ChainingModeCBC", KEY_128, None);
    let ecb = key(&mut guest, "ChainingModeECB", KEY_128, None);
    let cfb8 = key(&mut guest, "ChainingModeCFB", KEY_128, None);
    let cfb128 = key(&mut guest, "ChainingModeCFB", KEY_128, Some(16));
    let data = bytes(PLAIN);

    let refused = |guest: &mut Guest, call: Call, symbol: &str, status: u64, why: &str| {
        put(guest, IV, &bytes(START_IV));
        assert_eq!(call.run(guest, symbol), status, "{symbol}: {why}");
        assert_eq!(read(guest, OUTPUT, 0x100), [UNTOUCHED; 0x100], "{why}");
        assert_eq!(read(guest, IV, 16), bytes(START_IV), "{why}");
        assert_eq!(guest.u32_at(RESULT), RESULT_SENTINEL, "{why}");
    };

    for symbol in ["BCryptEncrypt", "BCryptDecrypt"] {
        for (key, length, iv) in [(cbc, 15, true), (ecb, 17, false), (cfb128, 15, true)] {
            let call = Call::new(&mut guest, key, &data[..length], iv);
            refused(&mut guest, call, symbol, INVALID_BUFFER_SIZE, "length");
        }
        let base = Call::new(&mut guest, cbc, &data[..16], true);
        let ecb_base = Call::new(&mut guest, ecb, &data[..16], false);
        let mut variants = Vec::new();
        for iv_length in [0, 15, 17, 32] {
            let mut call = base;
            call.iv_length = iv_length;
            variants.push((call, "cbIV other than 16"));
        }
        let mut call = base;
        (call.iv, call.iv_length) = (0, 0);
        variants.push((call, "CBC without pbIV"));
        let mut call = base;
        call.iv = 0;
        variants.push((call, "null pbIV with a length"));
        let mut call = base;
        call.iv = UNMAPPED;
        variants.push((call, "unreadable pbIV"));
        let mut call = base;
        call.iv = READ_ONLY;
        variants.push((call, "pbIV that cannot be updated"));
        let mut call = ecb_base;
        (call.iv, call.iv_length) = (IV, 16);
        variants.push((call, "pbIV under ECB"));
        let mut call = ecb_base;
        call.iv_length = 16;
        variants.push((call, "cbIV under ECB"));
        for flags in [2, 4, 8, 0x8000_0000] {
            let mut call = base;
            call.flags = flags;
            variants.push((call, "unknown flag"));
        }
        let mut call = base;
        call.padding = VALUE;
        variants.push((call, "padding info on a symmetric mode"));
        let mut call = base;
        (call.input, call.output) = (0, 0);
        variants.push((call, "null input and output"));
        let mut call = base;
        call.input = 0;
        variants.push((call, "null input with a length"));
        let mut call = base;
        call.input = UNMAPPED;
        variants.push((call, "unreadable input"));
        let mut call = base;
        call.output = READ_ONLY;
        variants.push((call, "unwritable output"));
        let mut call = base;
        call.result = 0;
        variants.push((call, "null pcbResult"));
        let mut call = base;
        call.input_length = 16 * 1024 * 1024 + 16;
        variants.push((call, "input above the bound"));
        for (call, why) in variants {
            refused(&mut guest, call, symbol, INVALID_PARAMETER, why);
        }
        let mut call = base;
        call.output_length = 15;
        refused(&mut guest, call, symbol, BUFFER_TOO_SMALL, "short output");
        for key in [cfb8, cfb128] {
            let mut call = Call::new(&mut guest, key, &data[..16], true);
            call.flags = BLOCK_PADDING;
            refused(&mut guest, call, symbol, NOT_SUPPORTED, "padding under CFB");
        }
    }

    // Removing padding needs at least one whole block.
    for length in [0, 15, 17] {
        let mut call = Call::new(&mut guest, cbc, &data[..length], true);
        call.flags = BLOCK_PADDING;
        refused(
            &mut guest,
            call,
            "BCryptDecrypt",
            INVALID_BUFFER_SIZE,
            "padded ciphertext length",
        );
    }

    // CFB8 takes any length, and a size query without padding needs no IV.
    let call = Call::new(&mut guest, cfb8, &data[..15], true);
    put(&mut guest, IV, &bytes(START_IV));
    assert_eq!(call.run(&mut guest, "BCryptEncrypt"), SUCCESS);
    assert_eq!(read(&guest, OUTPUT, 15), bytes(CFB8_128)[..15]);
    for symbol in ["BCryptEncrypt", "BCryptDecrypt"] {
        let mut query = Call::new(&mut guest, cbc, &data[..32], false);
        query.output = 0;
        assert_eq!(query.run(&mut guest, symbol), SUCCESS);
        assert_eq!(guest.u32_at(RESULT), 32);
    }

    // An empty unpadded operation succeeds and leaves the chaining value.
    put(&mut guest, IV, &bytes(START_IV));
    let call = Call::new(&mut guest, cbc, &[], true);
    assert_eq!(call.run(&mut guest, "BCryptEncrypt"), SUCCESS);
    assert_eq!(guest.u32_at(RESULT), 0);
    assert_eq!(read(&guest, IV, 16), bytes(START_IV));

    assert_eq!(guest.call("BCryptDestroyKey", &[cbc]), SUCCESS);
    let call = Call::new(&mut guest, cbc, &data[..16], true);
    refused(
        &mut guest,
        call,
        "BCryptEncrypt",
        INVALID_HANDLE,
        "destroyed key",
    );
}

fn property(guest: &mut Guest, handle: u64, name: &str) -> (u64, Vec<u8>) {
    wide(guest, PROPERTY, name);
    let status = guest.call(
        "BCryptGetProperty",
        &[handle, PROPERTY, OUTPUT, 0x80, RESULT, 0],
    );
    if status != SUCCESS {
        return (status, Vec::new());
    }
    (status, read(guest, OUTPUT, guest.u32_at(RESULT) as usize))
}

fn dword(value: u32) -> (u64, Vec<u8>) {
    (SUCCESS, value.to_le_bytes().to_vec())
}

fn text(value: &str) -> (u64, Vec<u8>) {
    let encoded = value
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    (SUCCESS, encoded)
}

#[test]
fn aes_key_properties_follow_the_chaining_mode() {
    let mut guest = Guest::new(IMPORTS, &[]);
    let provider = open(&mut guest);
    assert_eq!(
        property(&mut guest, provider, "ChainingMode"),
        text("ChainingModeCBC")
    );
    assert_eq!(property(&mut guest, provider, "BlockLength"), dword(16));
    assert_eq!(property(&mut guest, provider, "ObjectLength"), dword(512));
    assert_eq!(property(&mut guest, provider, "KeyLength").0, NOT_SUPPORTED);

    for mode in ["ChainingModeCBC", "ChainingModeECB", "ChainingModeCFB"] {
        assert_eq!(set_mode(&mut guest, provider, mode), SUCCESS);
        for (secret, bits) in [(KEY_128, 128), (KEY_192, 192), (KEY_256, 256)] {
            let key = generate(&mut guest, provider, secret, OBJECT);
            assert_eq!(property(&mut guest, key, "ChainingMode"), text(mode));
            assert_eq!(property(&mut guest, key, "BlockLength"), dword(16));
            assert_eq!(property(&mut guest, key, "ObjectLength"), dword(512));
            assert_eq!(property(&mut guest, key, "KeyLength"), dword(bits));
            assert_eq!(property(&mut guest, key, "KeyStrength"), dword(bits));
            assert_eq!(property(&mut guest, key, "AlgorithmName"), text("AES"));
            let segment = property(&mut guest, key, "MessageBlockLength");
            if mode == "ChainingModeCFB" {
                assert_eq!(segment, dword(1));
            } else {
                assert_eq!(segment.0, NOT_SUPPORTED);
                assert_eq!(set_segment(&mut guest, key, 16), NOT_SUPPORTED);
            }
            assert_eq!(guest.call("BCryptDestroyKey", &[key]), SUCCESS);
            assert_eq!(read(&guest, OBJECT, 512), vec![0; 512]);
            assert_eq!(property(&mut guest, key, "KeyLength").0, INVALID_HANDLE);
        }
    }

    // The chaining mode and the CFB segment can also be set on a key.
    let key = generate(&mut guest, provider, KEY_128, 0);
    assert_eq!(set_mode(&mut guest, key, "ChainingModeCFB"), SUCCESS);
    assert_eq!(set_segment(&mut guest, key, 16), SUCCESS);
    assert_eq!(property(&mut guest, key, "MessageBlockLength"), dword(16));
    for segment in [0, 2, 8, 15, 17, 32] {
        assert_eq!(set_segment(&mut guest, key, segment), NOT_SUPPORTED);
    }
    assert_eq!(
        guest.call("BCryptSetProperty", &[key, PROPERTY, VALUE, 2, 0]),
        INVALID_PARAMETER
    );
    assert_eq!(property(&mut guest, key, "MessageBlockLength"), dword(16));
    assert_eq!(set_mode(&mut guest, key, "ChainingModeECB"), SUCCESS);
    assert_eq!(
        property(&mut guest, key, "ChainingMode"),
        text("ChainingModeECB")
    );
    assert_eq!(
        set_mode(&mut guest, key, "ChainingModeCCM"),
        INVALID_PARAMETER
    );
    assert_eq!(set_segment(&mut guest, provider, 16), NOT_SUPPORTED);
    assert_eq!(set_segment(&mut guest, 0x1234, 16), INVALID_HANDLE);
    assert_eq!(
        set_mode(&mut guest, 0x1234, "ChainingModeCBC"),
        INVALID_HANDLE
    );
}
