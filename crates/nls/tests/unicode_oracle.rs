// SPDX-License-Identifier: GPL-3.0-or-later
use std::cmp::Ordering;
use std::io::{BufReader, Read};
use std::process::{Command, Stdio};

fn oracle_python() -> Command {
    let versioned = Command::new("python3.12")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    Command::new(if versioned { "python3.12" } else { "python3" })
}
use xenora_nls::{
    NlsError, classification, collation as c,
    normalization::{Form, decode_utf16, normalize},
    ucd,
};

fn read_string(reader: &mut impl Read, size: u16) -> String {
    let mut bytes = vec![0; usize::from(size)];
    reader.read_exact(&mut bytes).unwrap();
    String::from_utf8(bytes).unwrap()
}

fn sized_string(reader: &mut impl Read) -> String {
    let mut size = [0; 2];
    reader.read_exact(&mut size).unwrap();
    read_string(reader, u16::from_le_bytes(size))
}

#[test]
fn python_unicode_oracle() {
    let mut python = oracle_python()
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/nls_oracle.py"))
        .stdout(Stdio::piped())
        .spawn()
        .expect("Python 3.12");
    let mut reader = BufReader::new(python.stdout.take().unwrap());
    let mut index = 0;
    loop {
        let mut size = [0; 2];
        if reader.read(&mut size[..1]).unwrap() == 0 {
            break;
        }
        reader.read_exact(&mut size[1..]).unwrap();
        let input = read_string(&mut reader, u16::from_le_bytes(size));
        for form in [Form::Nfc, Form::Nfd, Form::Nfkc, Form::Nfkd] {
            let expected = sized_string(&mut reader);
            assert_eq!(
                normalize(&input, form).unwrap(),
                expected,
                "case {index}, {form:?}, {input:?}"
            );
        }
        assert_eq!(
            ucd::casefold(&input),
            sized_string(&mut reader),
            "case {index}"
        );
        for c in input.chars() {
            let mut expected = [0; 1];
            reader.read_exact(&mut expected).unwrap();
            assert_eq!(ucd::combining(c), expected[0], "U+{:04X}", c as u32);
        }
        index += 1;
    }
    assert!(python.wait().unwrap().success());
    assert_eq!(index, 1_112_064 + 8 + 2000);
}

#[test]
fn collation_and_mapping() {
    assert_eq!(
        c::compare("é", "e", "fr-FR", c::NORM_IGNORENONSPACE).unwrap(),
        Ordering::Equal
    );
    assert_eq!(
        c::compare("I\u{307}", "i", "tr-TR", c::LINGUISTIC_IGNORECASE).unwrap(),
        Ordering::Equal
    );
    assert_eq!(c::compare("A", "a", "en-US", 0).unwrap(), Ordering::Less);
    assert_eq!(c::map("abcｶﾞ", "ja-JP", c::LCMAP_HIRAGANA).unwrap(), "abcが");
    assert_eq!(
        c::compare("I", "ı", "tr-TR", c::LINGUISTIC_IGNORECASE).unwrap(),
        Ordering::Equal
    );
    assert_eq!(
        c::compare("İ", "i", "tr-TR", c::LINGUISTIC_IGNORECASE).unwrap(),
        Ordering::Equal
    );
    assert_eq!(
        c::compare("item2", "item10", "en-US", c::SORT_DIGITSASNUMBERS).unwrap(),
        Ordering::Less
    );
    assert_eq!(
        c::compare(
            "item9999999999999999999999999",
            "item10000000000000000000000000",
            "en-US",
            c::SORT_DIGITSASNUMBERS
        )
        .unwrap(),
        Ordering::Less
    );
    assert_eq!(
        c::compare("Ａ", "A", "ja-JP", c::NORM_IGNOREWIDTH).unwrap(),
        Ordering::Equal
    );
    assert_eq!(
        c::compare("カ", "か", "ja-JP", c::NORM_IGNOREKANATYPE).unwrap(),
        Ordering::Equal
    );
    assert_eq!(
        c::compare("A-B", "AB", "en-US", c::NORM_IGNORESYMBOLS).unwrap(),
        Ordering::Equal
    );
    assert_eq!(
        c::map("Straße", "de-DE", c::LCMAP_UPPERCASE).unwrap(),
        "STRASSE"
    );
    assert_eq!(c::map("ガ", "ja-JP", c::LCMAP_HALFWIDTH).unwrap(), "ｶﾞ");
    assert_eq!(c::map("ｶﾞ", "ja-JP", c::LCMAP_FULLWIDTH).unwrap(), "ガ");
    assert_eq!(
        c::map("カタカナ", "ja-JP", c::LCMAP_HIRAGANA).unwrap(),
        "かたかな"
    );
    assert_eq!(
        c::fold("Ａﬁ²", 1 | c::MAP_FOLDCZONE),
        Err(NlsError::InvalidFlags)
    );
    assert_eq!(c::fold("Ａﬁ²", c::MAP_FOLDCZONE).unwrap(), "Afi2");
    assert_eq!(c::fold("²Ⅲ", c::MAP_FOLDDIGITS).unwrap(), "2Ⅲ");
    assert_eq!(c::fold("Æß", c::MAP_EXPAND_LIGATURES).unwrap(), "AEss");
    assert_eq!(classification::classify("Aé", 1).unwrap()[0] & 0x101, 0x101);
    assert_eq!(classification::classify("Aא١", 2).unwrap(), [1, 2, 6]);
    assert_eq!(classification::classify("カあ", 3).unwrap()[0] & 0x10, 0x10);
    for flags in [
        0,
        c::NORM_IGNORECASE,
        c::SORT_DIGITSASNUMBERS,
        c::NORM_IGNORENONSPACE,
    ] {
        for a in ["a", "a-", "A", "é", "e", "item9", "item10"] {
            for b in ["a", "a-", "A", "é", "e", "item9", "item10"] {
                assert_eq!(
                    c::compare(a, b, "en-US", flags).unwrap(),
                    c::sort_key(a, "en-US", flags)
                        .unwrap()
                        .cmp(&c::sort_key(b, "en-US", flags).unwrap())
                );
            }
        }
    }
}

#[test]
fn deterministic_utf16_mutations() {
    let mut rng = 0xa87654dca12309fe_u64;
    for i in 0..12_000 {
        let mut input = Vec::new();
        for _ in 0..(i % 32) {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            input.push(rng as u16);
        }
        match String::from_utf16(&input) {
            Ok(s) => {
                assert_eq!(decode_utf16(&input).unwrap(), s);
                for form in [Form::Nfc, Form::Nfd, Form::Nfkc, Form::Nfkd] {
                    let n = normalize(&s, form).unwrap();
                    assert_eq!(normalize(&n, form).unwrap(), n);
                }
            }
            Err(_) => assert_eq!(decode_utf16(&input), Err(NlsError::InvalidUnicode)),
        }
    }
}
