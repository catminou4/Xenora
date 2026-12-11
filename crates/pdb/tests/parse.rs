// SPDX-License-Identifier: GPL-3.0-or-later

//! Roundtrip of the Python-generated fixtures plus deterministic corruption
//! fuzzing: truncations, block cycles and bit flips must never panic.

use xenora_pdb::{Error, Pdb, SymbolKind};

const VALID: &[u8] = include_bytes!("../../../fixtures/pdb/witness.pdb");
const MISMATCHED: &[u8] = include_bytes!("../../../fixtures/pdb/mismatched.pdb");

#[test]
fn the_fixture_parses_with_symbols_and_lines() {
    let pdb = Pdb::parse(VALID).expect("the fixture parses");
    assert_eq!(pdb.guid(), bytes::hex());
    assert_eq!(pdb.age(), 7);
    assert!(!pdb.sections().is_empty());
    assert_eq!(pdb.sections()[0].rva_start, 0x1000);

    let names: Vec<&str> = pdb
        .modules()
        .iter()
        .flat_map(|module| module.symbols.iter().map(|symbol| symbol.name.as_str()))
        .collect();
    for expected in [
        "hidden_helper",
        "exported_entry",
        "public_anchor",
        "global_counter",
    ] {
        assert!(names.contains(&expected), "missing symbol {expected}");
    }
    let hidden = pdb
        .modules()
        .iter()
        .flat_map(|module| &module.symbols)
        .find(|symbol| symbol.name == "hidden_helper")
        .expect("the hidden procedure");
    assert_eq!(hidden.kind, SymbolKind::LocalProcedure);
    assert_eq!(hidden.section, 1);
    assert_eq!(hidden.offset, 0x40);
    assert_eq!(hidden.length, 0x30);

    // The line table maps the hidden helper at .text+0x40 (RVA 0x1040).
    let rva = pdb.rva_of(1, 0x40).expect("section conversion");
    assert_eq!(rva, 0x1040);
    let (file, line, column) = pdb.lookup_line(0x1040).expect("a line hit");
    assert_eq!(file, "main.c");
    assert_eq!(line, 40);
    assert_eq!(column, Some(5));
    let (_, line, _) = pdb.lookup_line(0x1055).expect("mid-line hit");
    assert_eq!(line, 41);
    let (_, line, _) = pdb.lookup_line(0x1085).expect("exported hit");
    assert_eq!(line, 50);
    assert!(pdb.lookup_line(0x500).is_none(), "outside the contribution");
}

mod bytes {
    pub fn hex() -> [u8; 16] {
        [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ]
    }
}

#[test]
fn the_mismatched_fixture_differs_only_in_identity() {
    let pdb = Pdb::parse(MISMATCHED).expect("the mismatched fixture parses");
    assert_ne!(pdb.guid(), bytes::hex());
    assert_eq!(pdb.age(), 7);
}

#[test]
fn truncations_never_panic() {
    for length in 0..VALID.len() {
        if length % 97 != 0 {
            continue;
        }
        let _ = Pdb::parse(&VALID[..length]);
    }
    // Exhaustive truncation of the first kilobyte, which holds every
    // header and the stream directory.
    for length in 0..1024 {
        let _ = Pdb::parse(&VALID[..length]);
    }
}

#[test]
fn bit_flips_never_panic() {
    let mut state = 0x853c49e6748fea9au64;
    for round in 0..256 {
        let mut corrupted = VALID.to_vec();
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let at = (state >> 33) as usize % corrupted.len();
        corrupted[at] ^= 1 << (round % 8);
        let _ = Pdb::parse(&corrupted);
    }
}

#[test]
fn garbage_is_rejected_without_panic() {
    assert!(matches!(
        Pdb::parse(&[]),
        Err(Error::NotMsf | Error::Truncated)
    ));
    assert!(matches!(Pdb::parse(&[0u8; 4096]), Err(Error::NotMsf)));
    let mut header_only = VALID[..56].to_vec();
    header_only.extend([0u8; 456]);
    let _ = Pdb::parse(&header_only);
}

#[test]
fn zeroed_block_numbers_are_bounded() {
    // Corrupt the block map to point every directory block at block zero:
    // the superblock is not a valid directory, so parsing must fail cleanly.
    let mut corrupted = VALID.to_vec();
    let block_map_at = u32::from_le_bytes(corrupted[52..56].try_into().unwrap()) as usize * 512;
    for index in 0..16 {
        corrupted[block_map_at + index * 4..block_map_at + index * 4 + 4].copy_from_slice(&[0; 4]);
    }
    let _ = Pdb::parse(&corrupted);
}
