// SPDX-License-Identifier: GPL-3.0-or-later

//! Wave32 full-width VOP3 multiplication. AMD RDNA 2 ISA guide §12.12,
//! pages 174–175. The expected product words are independent literal anchors.

#[path = "operand_domains/harness.rs"]
#[allow(dead_code)]
mod harness;
#[path = "../independent_ref.rs"]
mod independent_ref;

use harness::{Case, words};
use xenora_shader::{Architecture, CompileError, compile};

const FORMS: [(u32, &str); 3] = [
    (361, "v_mul_lo_u32"),
    (362, "v_mul_hi_u32"),
    (364, "v_mul_hi_i32"),
];
const EXEC_MASKS: [u32; 3] = [u32::MAX, 0x8000_0001, 0];
const LANE_COUNT: usize = 35;
const OLD_DEST: u32 = 0xabad_1dea;
const PRODUCT_OFFSET: usize = 9 * 4;

// (left, right, [unsigned low, unsigned high, signed high])
const ANCHORS: [(u32, u32, [u32; 3]); 7] = [
    (
        0xffff_ffff,
        0xffff_ffff,
        [0x0000_0001, 0xffff_fffe, 0x0000_0000],
    ),
    (
        0x8000_0000,
        0x0000_0002,
        [0x0000_0000, 0x0000_0001, 0xffff_ffff],
    ),
    (
        0x8000_0000,
        0x8000_0000,
        [0x0000_0000, 0x4000_0000, 0x4000_0000],
    ),
    (
        0x0100_0000,
        0x0100_0000,
        [0x0000_0000, 0x0001_0000, 0x0001_0000],
    ),
    (
        0x7fff_ffff,
        0x8000_0000,
        [0x8000_0000, 0x3fff_ffff, 0xc000_0000],
    ),
    (
        0x8000_0001,
        0xffff_ffff,
        [0x7fff_ffff, 0x8000_0000, 0x0000_0000],
    ),
    (
        0x0100_0001,
        0x0100_0001,
        [0x0200_0001, 0x0001_0000, 0x0001_0000],
    ),
];

fn program(opcode: u32, dst: u32, multiplier: u32, exec: u32) -> Vec<u8> {
    let code = [
        0xe030_2000,
        0x8000_0100, // buffer_load_dword v1
        0xbf8c_3f70, // wait for the load
        0x7ffe_02ff,
        multiplier, // v255 = multiplier
        0x7e08_02ff,
        OLD_DEST, // v4 is initialized for inactive lanes
        0xbefe_03ff,
        exec,
        0xd400_0000 | opcode << 16 | dst,
        0x0203_ff01, // SRC0 = v1, SRC1 = v255, unused SRC2 = inline 0
        0xbefe_03c1, // restore full EXEC before the store
        0xe070_2000,
        0x8001_0000 | dst << 8,
        0xbbfd_0000,
        0xbf81_0000,
    ];
    words(&code)
}

fn cases() -> Vec<Case> {
    let mut cases = Vec::new();
    for (column, (opcode, form)) in FORMS.into_iter().enumerate() {
        for (lhs, rhs, products) in ANCHORS {
            for exec in EXEC_MASKS {
                for (dst, old) in [(1, lhs), (4, OLD_DEST)] {
                    let expected = (0..LANE_COUNT)
                        .map(|lane| {
                            if exec & (1 << (lane % 32)) != 0 {
                                products[column]
                            } else {
                                old
                            }
                        })
                        .collect();
                    cases.push(Case {
                        form,
                        family: "VOP3 full-width multiplication",
                        label: format!(
                            "{form}: {lhs:#010x} × {rhs:#010x}, EXEC={exec:#010x}, v{dst}"
                        ),
                        code: program(opcode, dst, rhs, exec),
                        input: vec![lhs; LANE_COUNT],
                        expected,
                    });
                }
            }
        }
    }
    cases
}

#[test]
fn full_width_products_match_the_guide_on_both_cpu_interpreters() {
    let cases = cases();
    assert_eq!(
        cases.len(),
        FORMS.len() * ANCHORS.len() * EXEC_MASKS.len() * 2
    );
    harness::check_reference(&cases).assert_none("compiler and reference full-width products");
    for case in &cases {
        let actual = independent_ref::execute(&case.code, &case.input)
            .unwrap_or_else(|error| panic!("{}: {error:?}", case.label));
        assert_eq!(actual, case.expected, "{}", case.label);
    }
    eprintln!(
        "{} full-width product cases per CPU interpreter",
        cases.len()
    );
}

#[test]
fn full_width_products_reject_unsupported_encodings_at_the_instruction() {
    let mut count = 0;
    for (opcode, form) in FORMS {
        let valid = program(opcode, 4, u32::MAX, u32::MAX);
        let first = 0xd400_0000 | opcode << 16 | 4;
        let second = 0x0203_ff01;
        let mut rejected = vec![
            ("missing second word".to_owned(), vec![first]),
            (
                "nonzero SRC2 padding".to_owned(),
                vec![first, second | 1 << 18],
            ),
        ];
        // ABS, OP_SEL and CLAMP occupy the first instruction word.
        for bit in 8..16 {
            rejected.push((
                format!("first-word modifier bit {bit}"),
                vec![first | 1 << bit, second],
            ));
        }
        // OMOD and NEG occupy the second instruction word.
        for bit in 27..32 {
            rejected.push((
                format!("second-word modifier bit {bit}"),
                vec![first, second | 1 << bit],
            ));
        }
        for (src, shift) in [(0, 0), (1, 9)] {
            for selector in [0, 106, 129, 255] {
                let mut words = vec![first, (second & !(511 << shift)) | selector << shift];
                if selector == 255 {
                    words.push(0x8765_4321);
                }
                rejected.push((format!("SRC{src} selector {selector}"), words));
            }
        }
        for (label, instruction) in rejected {
            let mut code = valid[..PRODUCT_OFFSET].to_vec();
            code.extend(words(&instruction));
            if instruction.len() != 1 {
                code.extend_from_slice(&valid[PRODUCT_OFFSET + 8..]);
            }
            match compile(Architecture::Gfx1030, &code) {
                Err(CompileError::Decode(error)) => {
                    assert_eq!(error.offset, PRODUCT_OFFSET, "{form}: {label}");
                }
                actual => panic!("{form}: {label}: expected a decode error, got {actual:?}"),
            }
            let error = xenora_ref::execute(&code, &[1]).expect_err(&label);
            assert_eq!(error.offset, PRODUCT_OFFSET, "{form}: {label}");
            assert!(
                independent_ref::execute(&code, &[1]).is_err(),
                "{form}: {label} was accepted by the independent interpreter"
            );
            count += 1;
        }
    }
    eprintln!("{count} full-width product encoding rejections");
}

#[test]
#[ignore = "requires a native Metal device with API and shader validation"]
fn full_width_products_match_the_guide_on_native_metal() {
    assert_eq!(std::env::var("MTL_DEBUG_LAYER").as_deref(), Ok("1"));
    assert_eq!(std::env::var("MTL_SHADER_VALIDATION").as_deref(), Ok("1"));
    let cases = cases();
    let (failures, programs) = harness::check_metal(&cases);
    failures.assert_none("native Metal full-width products");
    eprintln!(
        "{} full-width product cases in {programs} Metal programs",
        cases.len()
    );
}
