// SPDX-License-Identifier: GPL-3.0-or-later
use xenora_tls::tls12::tls_prf;

fn hex(input: &str) -> Vec<u8> {
    input
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn sha256_prf_known_answer() {
    // Public TLS 1.2 PRF test vector: secret, label, seed, 100 output bytes.
    let secret = hex("9bbe436ba940f017b17652849a71db35");
    let seed = hex("a0ba9f936cda311827a6f796ffd5198c");
    let expected = hex(concat!(
        "e3f229ba727be17b8d122620557cd453",
        "c2aab21d07c3d495329b52d4e61edb5a",
        "6b301791e90d35c9c9a46b4e14baf9af",
        "0fa022f7077def17abfd3797c0564bab",
        "4fbc91666e9def9b97fce34f796789ba",
        "a48082d122ee42c5a72e5a5110fff701",
        "87347b66",
    ));
    let mut actual = vec![0; expected.len()];
    tls_prf(&secret, b"test label", &seed, &mut actual);
    assert_eq!(actual, expected);
}
