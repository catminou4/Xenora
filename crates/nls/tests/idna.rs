// SPDX-License-Identifier: GPL-3.0-or-later

use xenora_nls::NlsError;
use xenora_nls::idna::{
    IDN_ALLOW_UNASSIGNED, IDN_USE_STD3_ASCII_RULES, punycode_decode, punycode_encode, to_ascii,
    to_nameprep_unicode, to_unicode,
};

const STD3: u32 = IDN_USE_STD3_ASCII_RULES;

#[test]
fn punycode_known_answers() {
    // RFC 3492 section 7.1 and Python's built-in Punycode codec.
    let cases = [
        ("", ""),
        ("abc", "abc-"),
        ("bücher", "bcher-kva"),
        ("mañana", "maana-pta"),
        ("例え", "r8jz45g"),
        ("日本語", "wgv71a119e"),
        ("ليهمابتكلموشعربي؟", "egbpdaj6bu4bxfgehfvwxn"),
        ("他们为什么不说中文", "ihqwcrb4cv8a8dqg056pqjye"),
        (
            "Whycan'ttheyjustspeakEnglish",
            "Whycan'ttheyjustspeakEnglish-",
        ),
        ("😀", "e28h"),
    ];
    for (unicode, encoded) in cases {
        assert_eq!(punycode_encode(unicode).unwrap(), encoded);
        assert_eq!(punycode_decode(encoded).unwrap(), unicode);
    }
    for invalid in ["-", "-abc", "zzzzzzzzzzzzzzzzzzzzzzz", "é", "!", "9"] {
        assert!(punycode_decode(invalid).is_err(), "{invalid}");
    }
}

#[test]
fn idna_mapping_and_strict_labels() {
    for (input, expected, unicode) in [
        ("BÜCHER.example", "xn--bcher-kva.example", "bücher.example"),
        (
            "例え。日本語．",
            "xn--r8jz45g.xn--wgv71a119e.",
            "例え.日本語.",
        ),
        ("ＦＯＯ｡ＥＸＡＭＰＬＥ", "foo.example", "foo.example"),
        (
            "XN--BCHER-KVA.example",
            "xn--bcher-kva.example",
            "bücher.example",
        ),
        ("faß.de", "xn--fa-hia.de", "faß.de"),
        ("e\u{301}.org", "xn--9ca.org", "é.org"),
    ] {
        assert_eq!(to_ascii(input, STD3).unwrap(), expected);
        assert_eq!(to_unicode(expected, STD3).unwrap(), unicode);
        // RFC 3491 folding differs from IDNA2008 and prepares A-labels literally.
        let expected_nameprep = match input {
            "XN--BCHER-KVA.example" => "xn--bcher-kva.example",
            "faß.de" => "fass.de",
            _ => unicode,
        };
        assert_eq!(to_nameprep_unicode(input, STD3).unwrap(), expected_nameprep);
    }
    for bad in [
        "",
        ".",
        "a..b",
        ".a",
        "a..",
        "😀.com",
        "xn--e28h",
        "xn--",
        "xn--abc-",
        "xn--a",
        "xn---abc",
        "foo_bar",
        "a b",
        "-bad",
        "bad-",
        "ab--cd",
        "\u{301}a",
        "\u{fe0f}",
        "a\u{fdd0}",
        "a\u{200c}b",
        "abc·def",
        "a・b",
        "אa",
        "א1\u{0661}",
        "א.1",
        "a\u{034f}",
        "a\0b",
    ] {
        assert_eq!(to_ascii(bad, STD3), Err(NlsError::InvalidName), "{bad}");
    }
    assert_eq!(to_ascii("ok", 4), Err(NlsError::InvalidFlags));
    assert_eq!(to_unicode("bücher", STD3), Err(NlsError::InvalidName));
    assert_eq!(to_ascii("_tcp.example", 0).unwrap(), "_tcp.example");
    assert!(to_ascii("\u{0378}", STD3).is_err());
    assert!(to_ascii("\u{0378}", STD3 | IDN_ALLOW_UNASSIGNED).is_ok());
    assert!(to_ascii("\u{fdd0}", IDN_ALLOW_UNASSIGNED).is_err());
    assert!(to_ascii("\u{2065}", IDN_ALLOW_UNASSIGNED).is_err());
    assert!(to_ascii("l·l", STD3).is_ok());
    assert!(to_ascii("日本・語", STD3).is_ok());
    assert!(to_ascii("שלום.example", STD3).is_ok());
}

#[test]
fn dns_wire_limits() {
    let full = [
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(61),
    ]
    .join(".");
    assert_eq!(full.len(), 253);
    assert!(to_ascii(&full, STD3).is_ok());
    assert!(to_ascii(&format!("{full}."), STD3).is_ok());
    assert!(to_ascii(&format!("{full}a"), STD3).is_err());
    assert!(to_ascii(&"a".repeat(64), STD3).is_err());
    assert!(to_ascii(&"é".repeat(58), STD3).is_err());
}

#[test]
fn deterministic_mutations() {
    let mut bits = 0x4dd2_a61b_u32;
    let alphabet = [
        'a', 'Z', 'ß', '中', '🙂', '.', '-', '9', '\u{fe0f}', '\u{3002}', '\u{301}', '\u{378}',
        '\u{200d}', '\0', 'א',
    ];
    for iteration in 0..10_240 {
        let mut text = String::new();
        for _ in 0..iteration % 80 {
            bits = bits.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            text.push(alphabet[bits as usize % alphabet.len()]);
        }
        let encoded = punycode_encode(&text).unwrap();
        assert_eq!(punycode_decode(&encoded).unwrap(), text);
        if let Ok(ascii) = to_ascii(&text, STD3) {
            let unicode = to_unicode(&ascii, STD3).unwrap();
            assert_eq!(to_ascii(&unicode, STD3).unwrap(), ascii);
        }
    }
}

#[test]
fn legacy_nameprep_uses_unicode_3_2_and_rfc3491() {
    use std::process::Command;

    // These labels are within Unicode 3.2 and satisfy both RFC Nameprep
    // and the Win32 DNS constraints. Five CJK scalars have historical
    // normalization corrections, which distinguish the frozen database
    // from the modern UAX #15 implementation.
    let labels = [
        "Straße",
        "A\u{00ad}B",
        "U\u{200b}N",
        "℡",
        "\u{0345}",
        "\u{2f868}",
        "\u{2f874}",
        "\u{2f91f}",
        "\u{2f95f}",
        "\u{2f9bf}",
        "\u{1100}\u{1161}\u{11a8}",
        "Σς",
        "Ⴀ",
        "ＡＢＣ",
        "שלום",
        "ا\u{0301}ب",
        "ا1ب",
        "e\u{0315}\u{0327}\u{0301}",
        "XN--BCHER-KVA",
    ];
    let oracle = Command::new("python3")
        .args([
            "-c",
            "import sys; from encodings.idna import nameprep; print(*map(nameprep, sys.argv[1:]), sep='\\n')",
        ])
        .args(labels)
        .output()
        .expect("Python 3.12 Nameprep oracle");
    assert!(oracle.status.success());
    let expected = String::from_utf8(oracle.stdout).unwrap();
    let cases: Vec<&str> = expected.lines().collect();
    assert_eq!(cases.len(), labels.len());
    for (label, expected) in labels.into_iter().zip(cases) {
        assert_eq!(
            to_nameprep_unicode(label, STD3).unwrap(),
            expected,
            "{label}"
        );
    }

    assert_eq!(to_nameprep_unicode("faß", STD3).unwrap(), "fass");
    assert_eq!(to_ascii("faß", STD3).unwrap(), "xn--fa-hia");
    assert_eq!(
        to_nameprep_unicode("Ａ。Straße．", STD3).unwrap(),
        "a.strasse."
    );
    assert_eq!(to_nameprep_unicode("\u{2f868}", STD3).unwrap(), "\u{2136a}");
    for invalid in [
        "\u{00ad}", // mapped to empty
        "a b",
        "foo_bar",
        "-a",
        "a-",
        "\u{e000}",
        "\u{fdd0}",
        "a\u{200e}b",
        "اaب",
        "1اب",
        "اب1",
        "\u{1f600}",
        "\u{0221}",
    ] {
        assert_eq!(
            to_nameprep_unicode(invalid, STD3),
            Err(NlsError::InvalidName),
            "{invalid}"
        );
    }
    assert_eq!(
        to_nameprep_unicode("\u{0221}", STD3 | IDN_ALLOW_UNASSIGNED).unwrap(),
        "\u{0221}"
    );
    assert_eq!(to_nameprep_unicode("foo_bar", 0).unwrap(), "foo_bar");
    assert_eq!(
        to_nameprep_unicode("XN--BCHER-KVA", STD3).unwrap(),
        "xn--bcher-kva"
    );
}
