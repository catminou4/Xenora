// SPDX-License-Identifier: GPL-3.0-or-later

//! Acceptance evidence for the checked-in narrow buffer fixtures.
//!
//! `mubuf-subdword-load.s` loads the low byte and halfword of each lane's
//! word with both unsigned and signed extension, adds the four results, and
//! stores the low byte of the sum. `mubuf-subdword-store.s` loads the lane
//! word and stores its low halfword. The lane-isolated synthetic ABI maps the
//! dispatch index `v0` to byte address `lane * 4`, and its output image starts
//! at the diagnostic poison word `0xa5a5a5a5`, so a byte or halfword store
//! leaves the other bytes of that word unchanged.
//!
//! `mtbuf32-copy-x.s`, `-xy.s` and `-xyzw.s` load one record at the lane index
//! and store it to the output resource through `s[4:7]`. The tightly packed
//! records are one, two and four dwords wide, and a record must fit the whole
//! image: an incomplete tail record is dropped as a unit.
//!
//! The expected words below come from those listings, the format table in
//! `docs/shaders/buffer-memory.md` and the public RDNA 2 ISA guide. They are
//! not taken from the reference interpreter, the compiler or the decoder.
//!
//! `the_narrow_buffer_fixtures_match_the_hand_derived_output` is the headless
//! CPU case; `the_narrow_buffer_fixtures_match_on_native_metal` is ignored
//! and runs compiled MSL on a native Metal device.

use xenora_shader::{Architecture, ENTRY_POINT, compile};

const POISON: u32 = 0xa5a5_a5a5;

/// Boundary low bytes and halfwords for the signed and unsigned extensions,
/// with a lane group in the high byte so the two fixtures stay distinct.
fn input(len: usize) -> Vec<u32> {
    (0..len)
        .map(|lane| {
            let base = match lane % 8 {
                0 => 0x0000,
                1 => 0x007f,
                2 => 0x0080,
                3 => 0x00ff,
                4 => 0x0100,
                5 => 0x8000,
                6 => 0xffff,
                _ => 0x1234_5678,
            };
            base | (lane as u32 / 8) << 24
        })
        .collect()
}

fn load_ubyte(word: u32) -> u32 {
    word & 0xff
}

fn load_sbyte(word: u32) -> u32 {
    i32::from((word & 0xff) as u8 as i8) as u32
}

fn load_ushort(word: u32) -> u32 {
    word & 0xffff
}

fn load_sshort(word: u32) -> u32 {
    i32::from((word & 0xffff) as u16 as i16) as u32
}

/// The four loads add in listing order, then the byte store replaces the low
/// byte of the poison-filled output word and leaves the rest unchanged.
fn subdword_load_expected(data: &[u32]) -> Vec<u32> {
    data.iter()
        .map(|&word| {
            let sum = load_ubyte(word)
                .wrapping_add(load_sbyte(word))
                .wrapping_add(load_ushort(word))
                .wrapping_add(load_sshort(word));
            (POISON & 0xffff_ff00) | (sum & 0xff)
        })
        .collect()
}

/// `buffer_store_short` writes the low halfword and leaves the poison upper
/// halfword unchanged.
fn subdword_store_expected(data: &[u32]) -> Vec<u32> {
    data.iter()
        .map(|&word| (POISON & 0xffff_0000) | (word & 0xffff))
        .collect()
}

/// One 32-bit typed record per dispatch index. The whole record must fit the
/// image, so an incomplete tail record is dropped as a unit.
fn typed_copy_expected(data: &[u32], width: usize) -> Vec<u32> {
    let mut output = vec![0; data.len()];
    for index in 0..data.len() {
        let start = index * width;
        if start + width <= data.len() {
            output[start..start + width].copy_from_slice(&data[start..start + width]);
        }
    }
    output
}

struct Case {
    name: &'static str,
    forms: &'static [&'static str],
    len: usize,
    expected: fn(&[u32]) -> Vec<u32>,
    bytes: &'static [u8],
    /// Typed buffers use the zeroed shared output; the narrow MUBUF forms use
    /// the lane-isolated poison fill.
    zeroed: bool,
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "mubuf-subdword-load",
            forms: &[
                "buffer_load_ubyte",
                "buffer_load_sbyte",
                "buffer_load_ushort",
                "buffer_load_sshort",
                "buffer_store_byte",
            ],
            len: 64,
            expected: subdword_load_expected,
            bytes: include_bytes!("../../../fixtures/rdna2/mubuf-subdword-load.bin"),
            zeroed: false,
        },
        Case {
            name: "mubuf-subdword-store",
            forms: &["buffer_store_short"],
            len: 64,
            expected: subdword_store_expected,
            bytes: include_bytes!("../../../fixtures/rdna2/mubuf-subdword-store.bin"),
            zeroed: false,
        },
        Case {
            name: "mtbuf32-copy-x",
            forms: &["tbuffer_load_format_x", "tbuffer_store_format_x"],
            len: 64,
            expected: |data| typed_copy_expected(data, 1),
            bytes: include_bytes!("../../../fixtures/rdna2/mtbuf32-copy-x.bin"),
            zeroed: true,
        },
        Case {
            name: "mtbuf32-copy-xy",
            forms: &["tbuffer_load_format_xy", "tbuffer_store_format_xy"],
            len: 64,
            expected: |data| typed_copy_expected(data, 2),
            bytes: include_bytes!("../../../fixtures/rdna2/mtbuf32-copy-xy.bin"),
            zeroed: true,
        },
        Case {
            name: "mtbuf32-copy-xyzw",
            forms: &["tbuffer_load_format_xyzw", "tbuffer_store_format_xyzw"],
            len: 128,
            expected: |data| typed_copy_expected(data, 4),
            bytes: include_bytes!("../../../fixtures/rdna2/mtbuf32-copy-xyzw.bin"),
            zeroed: true,
        },
        Case {
            name: "mtbuf32-copy-xyzw-partial-tail",
            forms: &["tbuffer_load_format_xyzw", "tbuffer_store_format_xyzw"],
            len: 65,
            expected: |data| typed_copy_expected(data, 4),
            bytes: include_bytes!("../../../fixtures/rdna2/mtbuf32-copy-xyzw.bin"),
            zeroed: true,
        },
    ]
}

/// Every promoted row is exercised by at least one case.
fn covered_forms() -> Vec<&'static str> {
    let mut forms: Vec<&'static str> = cases()
        .iter()
        .flat_map(|case| case.forms)
        .copied()
        .collect();
    forms.sort_unstable();
    forms.dedup();
    forms
}

#[test]
fn the_narrow_buffer_fixtures_match_the_hand_derived_output() {
    assert_eq!(
        covered_forms(),
        [
            "buffer_load_sbyte",
            "buffer_load_sshort",
            "buffer_load_ubyte",
            "buffer_load_ushort",
            "buffer_store_byte",
            "buffer_store_short",
            "tbuffer_load_format_x",
            "tbuffer_load_format_xy",
            "tbuffer_load_format_xyzw",
            "tbuffer_store_format_x",
            "tbuffer_store_format_xy",
            "tbuffer_store_format_xyzw",
        ]
    );
    for case in cases() {
        let data = input(case.len);
        let expected = (case.expected)(&data);
        let actual = xenora_ref::execute(case.bytes, &data)
            .unwrap_or_else(|error| panic!("{}: {error:?}", case.name));
        assert_eq!(actual, expected, "{}", case.name);
        eprintln!("{}: {} words", case.name, expected.len());
    }
}

#[test]
#[ignore = "requires a native Metal device; run scripts/test-gpu.sh"]
fn the_narrow_buffer_fixtures_match_on_native_metal() {
    assert_eq!(std::env::var("MTL_DEBUG_LAYER").as_deref(), Ok("1"));
    assert_eq!(std::env::var("MTL_SHADER_VALIDATION").as_deref(), Ok("1"));
    let gpu = xenora_metal::NativeCompute::new().expect("native Metal device");
    for case in cases() {
        let compiled = compile(Architecture::Gfx1030, case.bytes)
            .unwrap_or_else(|error| panic!("{}: {error:?}", case.name));
        let data = input(case.len);
        let expected = (case.expected)(&data);
        let actual = if case.zeroed {
            gpu.run_words_zeroed(&compiled.msl, ENTRY_POINT, &data)
        } else {
            gpu.run_words(&compiled.msl, ENTRY_POINT, &data)
        }
        .unwrap_or_else(|error| panic!("{}: {error:?}", case.name));
        assert_eq!(actual, expected, "{}", case.name);
        eprintln!("{}: {} Metal words", case.name, expected.len());
    }
}
