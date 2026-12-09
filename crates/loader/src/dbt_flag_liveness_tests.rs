// SPDX-License-Identifier: GPL-3.0-or-later

// Per-flag liveness in the DBT (#1903). Included into `dbt::tests::flag_liveness`.
//
// The expected masks are derived by hand from the Intel SDM flag effects of
// each instruction (Vol. 2, instruction pages; Vol. 1, Appendix B for the
// condition codes), not from the liveness code. The agreement tests compare
// the translated engine with the interpreter, which always writes every flag
// an instruction defines, at every budget cut and at a fault.

const CF: u8 = CF_BIT;
const ZF: u8 = ZF_BIT;
const SF: u8 = SF_BIT;
const OF: u8 = OF_BIT;
const PF: u8 = PF_BIT;
const AF: u8 = AF_BIT;
const ALL: u8 = ALL_FLAGS;

const ADD_EAX_EBX: [u8; 2] = [0x01, 0xD8];
const SUB_EAX_EBX: [u8; 2] = [0x29, 0xD8];
const CMP_EAX_EBX: [u8; 2] = [0x39, 0xD8];
const CMP_ECX_EDX: [u8; 2] = [0x39, 0xD1];
const TEST_ECX_ECX: [u8; 2] = [0x85, 0xC9];
const XOR_EDI_EDI: [u8; 2] = [0x31, 0xFF];
const INC_ECX: [u8; 2] = [0xFF, 0xC1];
const ADC_ECX_EDX: [u8; 2] = [0x11, 0xD1];
const BT_ECX_EDX: [u8; 3] = [0x0F, 0xA3, 0xD1];
const BSF_ECX_EDX: [u8; 3] = [0x0F, 0xBC, 0xCA];
const MOV_EDX_MEM_RCX: [u8; 2] = [0x8B, 0x11];
/// andn eax, ebx, ecx (VEX.LZ.0F38.W0 F2 /r).
const ANDN_EAX_EBX_ECX: [u8; 5] = [0xC4, 0xE2, 0x60, 0xF2, 0xC1];
const HLT: u8 = 0xF4;

fn program(parts: &[&[u8]]) -> Vec<u8> {
    let mut code: Vec<u8> = parts.concat();
    code.push(HLT);
    code
}

fn live_masks(code: &[u8]) -> Vec<u8> {
    let mut memory = GuestMemory::new();
    memory
        .map_region_with_data(ENTRY, code.len(), MemoryPermissions::READ_EXECUTE, code)
        .unwrap();
    let mut insns = Vec::new();
    decode_block(&memory, ENTRY, MAX_BLOCK_INSTRUCTIONS, &mut insns).unwrap();
    flags_live_after(&insns)[..insns.len()].to_vec()
}

#[test]
fn condition_codes_read_the_sdm_flags() {
    // Appendix B: O, B, E, BE, S, P, L, LE and their negations.
    let expected = [OF, CF, ZF, CF | ZF, SF, PF, SF | OF, ZF | SF | OF];
    for code in 0..16u8 {
        assert_eq!(
            condition_flags(code),
            expected[usize::from(code >> 1)],
            "cc {code:#x}"
        );
    }
}

#[test]
fn a_full_writer_still_makes_every_earlier_flag_dead() {
    let code = program(&[&ADD_EAX_EBX, &CMP_EAX_EBX]);
    assert_eq!(live_masks(&code), [0, ALL, ALL]);
}

#[test]
fn logical_operations_leave_only_af_live() {
    // TEST writes CF, OF, SF, ZF and PF and leaves AF undefined, which the
    // translator keeps unchanged.
    let code = program(&[&ADD_EAX_EBX, &TEST_ECX_ECX]);
    assert_eq!(live_masks(&code), [AF, ALL, ALL]);
}

#[test]
fn inc_leaves_only_cf_live() {
    let code = program(&[&SUB_EAX_EBX, &INC_ECX]);
    assert_eq!(live_masks(&code), [CF, ALL, ALL]);
}

#[test]
fn setcc_keeps_only_its_condition_flags() {
    // setl dl reads SF and OF; the second compare writes every flag.
    let setl_dl: &[u8] = &[0x0F, 0x9C, 0xC2];
    let code = program(&[&CMP_EAX_EBX, setl_dl, &CMP_ECX_EDX]);
    assert_eq!(live_masks(&code), [SF | OF, 0, ALL, ALL]);
}

#[test]
fn cmov_reads_add_to_what_a_logical_operation_leaves() {
    // cmovb edx, esi reads CF; xor edi, edi leaves AF.
    let cmovb: &[u8] = &[0x0F, 0x42, 0xD6];
    let code = program(&[&CMP_EAX_EBX, cmovb, &XOR_EDI_EDI]);
    assert_eq!(live_masks(&code), [CF | AF, AF, ALL, ALL]);
}

#[test]
fn adc_keeps_the_carry_live() {
    let code = program(&[&CMP_EAX_EBX, &ADC_ECX_EDX, &CMP_EAX_EBX]);
    assert_eq!(live_masks(&code), [CF, 0, ALL, ALL]);
}

#[test]
fn bit_test_and_scan_write_only_their_flag() {
    // BT writes CF and BSF writes ZF; the SDM leaves the others undefined and
    // the translator keeps them.
    let code = program(&[&SUB_EAX_EBX, &BT_ECX_EDX, &BSF_ECX_EDX]);
    assert_eq!(live_masks(&code), [ALL & !CF & !ZF, ALL & !ZF, ALL, ALL]);
}

#[test]
fn memory_access_and_vex_forms_keep_every_flag_live() {
    let memory = program(&[&ADD_EAX_EBX, &MOV_EDX_MEM_RCX, &CMP_EAX_EBX]);
    assert_eq!(live_masks(&memory)[0], ALL);
    let vex = program(&[&ADD_EAX_EBX, &ANDN_EAX_EBX_ECX, &CMP_EAX_EBX]);
    assert_eq!(live_masks(&vex)[0], ALL);
}

/// `mov r32, imm32` for EAX, EBX, ECX, EDX or ESI.
fn mov(register: u8, value: u32) -> Vec<u8> {
    let mut bytes = vec![0xB8 + register];
    bytes.extend_from_slice(&value.to_le_bytes());
    bytes
}

const EAX: u8 = 0;
const ECX: u8 = 1;
const EDX: u8 = 2;
const EBX: u8 = 3;
const ESI: u8 = 6;

/// Pairs whose comparison sets each flag both ways: signed overflow, borrow,
/// equality with even parity, a negative result and an auxiliary borrow.
const PAIRS: [(u32, u32); 6] = [
    (0x7FFF_FFFF, 0xFFFF_FFFF),
    (0, 1),
    (5, 5),
    (0x8000_0000, 1),
    (0x10, 0x01),
    (0x0F, 0x01),
];

/// Run `code` on the interpreter and on both translated engines at every
/// budget up to one past its instruction count.
fn agree_at_every_budget(code: &[u8], instructions: usize) {
    for budget in 1..=instructions + 1 {
        agree_three_ways(code, MemoryPermissions::READ_EXECUTE, budget);
    }
}

#[test]
fn dead_flags_allow_64_bit_add_sub_immediates() {
    let code = program(&[
        // mov rax, i64::MAX
        &[0x48, 0xB8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F],
        &[0x48, 0x83, 0xC0, 1],            // add rax, 1 (sign-extended imm8)
        &[0x48, 0x2D, 0xFF, 0x0F, 0, 0],   // sub rax, 4095 (accumulator form)
        &[0x49, 0x83, 0xC0, 0xFF],         // add r8, -1
        &[0x83, 0xE8, 1],                  // sub eax, 1 (zero-extends the result)
        &[0x48, 0x81, 0xC1, 0, 0x10, 0, 0], // add rcx, 4096 (outside imm12)
        &[0x48, 0x83, 0xC0, 1],            // add rax, 1 (live flags at HLT)
    ]);
    let masks = live_masks(&code);
    assert_eq!(&masks[1..6], &[0; 5]);
    assert_eq!(masks[6], ALL);

    let mut memory = GuestMemory::new();
    memory
        .map_region_with_data(ENTRY, code.len(), MemoryPermissions::READ_EXECUTE, &code)
        .unwrap();
    let mut insns = Vec::new();
    let block = decode_block(&memory, ENTRY, MAX_BLOCK_INSTRUCTIONS, &mut insns).unwrap();
    let mut asm = Arm64Assembler::new();
    emit_translation_words(
        &mut asm,
        &mut Vec::new(),
        &insns,
        block.next_rip,
        MAX_BLOCK_INSTRUCTIONS,
        None,
    );
    // ARM64 ADD/SUB (immediate), without S, for X11, X9 and the two imm12s.
    let immediates: Vec<_> = asm
        .instructions()
        .iter()
        .copied()
        .filter(|word| matches!(word & 0xFFC0_0000, 0x9100_0000 | 0xD100_0000))
        .collect();
    assert_eq!(immediates, [0x9100_052B, 0xD13F_FD2B]);

    agree_at_every_budget(&code, 8);
}

#[test]
fn every_setcc_condition_agrees_with_the_interpreter() {
    for cc in 0..16u8 {
        for (left, right) in PAIRS {
            let setcc: &[u8] = &[0x0F, 0x90 + cc, 0xC2];
            let code = program(&[
                &mov(EAX, left),
                &mov(EBX, right),
                &CMP_EAX_EBX,
                setcc,
                &CMP_ECX_EDX,
            ]);
            agree_at_every_budget(&code, 6);
        }
    }
}

#[test]
fn every_cmov_condition_agrees_with_the_interpreter() {
    for cc in 0..16u8 {
        for (left, right) in PAIRS {
            let cmov: &[u8] = &[0x0F, 0x40 + cc, 0xD6];
            let code = program(&[
                &mov(EAX, left),
                &mov(EBX, right),
                &mov(ESI, 0x1234),
                &CMP_EAX_EBX,
                cmov,
                &XOR_EDI_EDI,
            ]);
            agree_at_every_budget(&code, 7);
        }
    }
}

#[test]
fn partial_writers_keep_the_earlier_flags_they_leave() {
    for (left, right) in PAIRS {
        let operands = [
            mov(EAX, left),
            mov(EBX, right),
            mov(ECX, right),
            mov(EDX, 3),
        ];
        let sequences: [&[&[u8]]; 6] = [
            &[&ADD_EAX_EBX, &TEST_ECX_ECX],
            &[&SUB_EAX_EBX, &INC_ECX],
            &[&ADD_EAX_EBX, &XOR_EDI_EDI],
            &[&CMP_EAX_EBX, &ADC_ECX_EDX, &CMP_EAX_EBX],
            &[&SUB_EAX_EBX, &BT_ECX_EDX, &BSF_ECX_EDX],
            &[&ADD_EAX_EBX, &ANDN_EAX_EBX_ECX, &CMP_EAX_EBX],
        ];
        for sequence in sequences {
            let mut parts: Vec<&[u8]> = operands.iter().map(Vec::as_slice).collect();
            parts.extend_from_slice(sequence);
            let code = program(&parts);
            agree_at_every_budget(&code, parts.len() + 1);
        }
    }
}

#[test]
fn a_fault_after_a_partial_writer_reports_exact_flags() {
    // RCX = 0 is unmapped, so the load faults after the ADD. The ADD flags
    // must all be stored even though TEST would overwrite most of them.
    for (left, right) in PAIRS {
        let code = program(&[
            &mov(EAX, left),
            &mov(EBX, right),
            &ADD_EAX_EBX,
            &MOV_EDX_MEM_RCX,
            &TEST_ECX_ECX,
        ]);
        let expected = interpreted(&code, MemoryPermissions::READ_EXECUTE, 16);
        assert!(matches!(expected.exit_reason, ExitReason::MemoryFault(_)));
        agree_at_every_budget(&code, 6);
    }
}

/// Alternating CMP/Jcc successors. Every first instruction on either branch
/// writes all arithmetic flags; the even/odd paths add two/one to EAX.
fn conditional_edge_loop(iterations: u32) -> Vec<u8> {
    let mut code = mov(ECX, iterations);
    code.extend_from_slice(&[
        0x31, 0xc0, 0x31, 0xd2, // xor eax,eax; xor edx,edx
        0x83, 0xfa, 0, 0x74, 8, // L: cmp edx,0; je A
        0x83, 0xc2, 0xff, 0x83, 0xc0, 2, 0xeb, 6, // B: edx--; eax+=2; jmp join
        0x83, 0xc2, 1, 0x83, 0xc0, 1, // A: edx++; eax+=1
        0x83, 0xe9, 1, 0x75, 0xe8, HLT, // join: ecx--; jne L; hlt
    ]);
    code
}

fn conditional_edge_engine(linking: bool, native_publication: bool) -> DbtEngine {
    let mut engine = if native_publication {
        DbtEngine::new_with_native_branch_publication(1024 * 1024).unwrap()
    } else {
        DbtEngine::new(1024 * 1024).unwrap()
    };
    engine.set_block_linking(linking);
    engine
}

#[test]
fn cross_edge_compare_plan_requires_a_native_predicate_and_full_writer() {
    let rx = MemoryPermissions::READ_EXECUTE;
    let mut code = conditional_edge_loop(8);
    let memory = link_memory(&code, rx);
    let source = decode_block(&memory, ENTRY + 9, MAX_BLOCK_INSTRUCTIONS).unwrap();
    assert_eq!(plan_deferred_compare(&source.insns, &memory, source.next_rip), Some(DeferredCompare { wide: false }));
    for rip in [ENTRY + 14, ENTRY + 22] {
        let target = decode_block(&memory, rip, 1).unwrap();
        assert!(overwrites_flags_on_entry(&target.insns[0]));
    }

    code[12] = 0x7a; // JP needs the guest parity bit, not NZCV.
    let memory = link_memory(&code, rx);
    let source = decode_block(&memory, ENTRY + 9, MAX_BLOCK_INSTRUCTIONS).unwrap();
    assert_eq!(plan_deferred_compare(&source.insns, &memory, source.next_rip), None);
    code[12] = 0x74;
    code[14..17].copy_from_slice(&[0x83, 0xd2, 0]); // adc edx,0 reads CF
    code[22..25].copy_from_slice(&[0xff, 0xc2, 0x90]); // inc edx keeps CF
    let memory = link_memory(&code, rx);
    let source = decode_block(&memory, ENTRY + 9, MAX_BLOCK_INSTRUCTIONS).unwrap();
    assert_eq!(plan_deferred_compare(&source.insns, &memory, source.next_rip), None);

    // A memory CMP can fault before producing flags, even with a full writer
    // on both sides of its following branch.
    let memory = link_memory(&[0x3b, 0x10, 0x74, 0, 0x83, 0xc0, 1, HLT], rx);
    let source = decode_block(&memory, ENTRY, MAX_BLOCK_INSTRUCTIONS).unwrap();
    assert_eq!(plan_deferred_compare(&source.insns, &memory, source.next_rip), None);
}

#[test]
fn cross_edge_compare_matches_at_every_budget_and_slice_boundary() {
    let code = conditional_edge_loop(8);
    let rx = MemoryPermissions::READ_EXECUTE;
    let expected = interpreted(&code, rx, 128);
    assert_eq!(expected.instructions_executed, 56);
    assert_eq!(expected.final_state.get(Register::Rax), 12);
    assert_eq!(expected.final_state.get(Register::Rcx), 0);
    assert_eq!(expected.final_state.get(Register::Rdx), 0);
    assert_eq!(expected.final_state.flags, RFlags { zf: true, pf: true, ..Default::default() });
    for (linking, native_publication) in [(false, false), (true, false), (true, true)] {
        let mut engine = conditional_edge_engine(linking, native_publication);
        let mut memory = link_memory(&code, rx);
        let result = engine.run(&mut link_cpu(), &mut memory, 128);
        assert_eq!(outcome(result, &memory), expected);
        let first_elisions = engine.link_metrics.flag_spills_elided;
        assert_eq!(first_elisions > 0, linking);
        for budget in 1..=57 {
            let expected = interpreted(&code, rx, budget);
            let mut memory = link_memory(&code, rx);
            let result = engine.run(&mut link_cpu(), &mut memory, budget);
            assert_eq!(outcome(result, &memory), expected, "budget {budget}, linking {linking}, publication {native_publication}");
        }
        for budget in [1, 5, 6, 11, 12, 15, 16, 17, 31, 32, 33, 55, 56] {
            let mut memory = link_memory(&code, rx);
            let result = engine.run_slice(&mut link_cpu(), &mut memory, budget);
            let expected = interpreted(&code, rx, result.instructions_executed);
            assert!(result.instructions_executed < budget + MAX_BLOCK_INSTRUCTIONS);
            assert_eq!(outcome(result, &memory), expected, "slice {budget}, publication {native_publication}");
        }
        let before = engine.link_metrics.flag_spills_elided;
        engine.set_hot_block_profiling(true);
        let mut memory = link_memory(&code, rx);
        let result = engine.run(&mut link_cpu(), &mut memory, 128);
        assert_eq!(outcome(result, &memory), expected);
        assert_eq!(engine.link_metrics.flag_spills_elided, before);
        if native_publication {
            assert!(engine.native_branch_publications() > 0);
        }
    }
}

/// Make the fallthrough consume the borrow from CMP EDX,1 (EDX=0), while
/// the taken edge starts with a full writer. Correct execution still toggles
/// EDX between zero and one and reaches the same scalar totals.
fn mixed_flag_edge_loop(iterations: u32) -> Vec<u8> {
    let mut code = conditional_edge_loop(iterations);
    code[11] = 1;
    code[14..17].copy_from_slice(&[0x83, 0xd2, 0]); // adc edx,0
    code[22..25].copy_from_slice(&[0x83, 0xc2, 0xff]); // add edx,-1
    code
}

#[test]
fn cross_edge_compare_materializes_before_a_verified_carry_reader_and_keeps_its_link() {
    let code = mixed_flag_edge_loop(8);
    // Inserting a NOP between CMP and JE disables deferral but preserves the
    // branch topology and results. The outer backedge moves one byte farther.
    let mut control = code.clone();
    control.insert(12, 0x90);
    control[33] = 0xe7;
    let rx = MemoryPermissions::READ_EXECUTE;
    for native_publication in [false, true] {
        let mut observed = Vec::new();
        for code in [&code, &control] {
            let expected = interpreted(code, rx, 128);
            assert_eq!(expected.final_state.get(Register::Rax), 12);
            assert_eq!(expected.final_state.get(Register::Rdx), 0);
            let mut engine = conditional_edge_engine(true, native_publication);
            let mut memory = link_memory(code, rx);
            let result = engine.run(&mut link_cpu(), &mut memory, 128);
            assert_eq!(outcome(result, &memory), expected);
            let before = engine.link_metrics;
            let dispatches = engine.metrics.dbt_dispatches;
            let result = engine.run(&mut link_cpu(), &mut memory, 128);
            assert_eq!(outcome(result, &memory), expected);
            observed.push((
                engine.link_metrics.flag_spills_elided - before.flag_spills_elided,
                engine.link_metrics.links_followed - before.links_followed,
                engine.metrics.dbt_dispatches - dispatches,
            ));
        }
        assert!(observed[0].0 > 0);
        assert_eq!(observed[1].0, 0);
        assert_eq!(observed[0].1, observed[1].1, "verified links still followed");
        assert_eq!(observed[0].2, observed[1].2, "no extra dispatcher returns");
    }
}

#[test]
fn cross_edge_compare_rechecks_rewritten_targets_before_omitting_flags() {
    let patched = mixed_flag_edge_loop(8);
    let mut original = patched.clone();
    original[14..17].copy_from_slice(&[0x83, 0xc2, 1]); // initial ADD EDX,1
    let rwx = MemoryPermissions::READ_WRITE_EXECUTE;
    for native_publication in [false, true] {
        let mut engine = conditional_edge_engine(true, native_publication);
        let mut memory = link_memory(&original, rwx);
        let result = engine.run(&mut link_cpu(), &mut memory, 128);
        assert_eq!(outcome(result, &memory), interpreted(&original, rwx, 128));
        assert!(engine.link_metrics.flag_spills_elided > 0);
        let retired = engine.link_metrics.targets_retired;
        // Replace the warmed fallthrough ADD with same-length ADC. A stale
        // full-writer proof would supply the wrong carry on a later visit.
        memory.write_bytes(ENTRY + 14, &patched[14..17]).unwrap();
        let result = engine.run(&mut link_cpu(), &mut memory, 128);
        assert_eq!(outcome(result, &memory), interpreted(&patched, rwx, 128));
        assert!(engine.link_metrics.targets_retired > retired);
    }
}

#[test]
fn cross_edge_compare_fault_before_source_or_on_rewritten_target_keeps_exact_flags() {
    // The load faults before CMP; its direct fault epilogue must never reach
    // the CMP rematerialization path with operands that were never loaded.
    let code = [0x01, 0xd8, 0x41, 0x8b, 0x08, 0x39, 0xd8, 0x74, 0, 0x83, 0xc0, 1, HLT];
    let rx = MemoryPermissions::READ_EXECUTE;
    let mut cpu = link_cpu();
    cpu.set(Register::Rax, 0x7fff_ffff);
    cpu.set(Register::Rbx, 1);
    cpu.set(Register::R8, 0x9000);
    let expected = interpreted_with_cpu(cpu.clone(), &code, rx, 64);
    let (actual, engine) = translated_with_cpu(cpu, &code, rx, 64, true);
    assert_eq!(actual, expected);
    assert_eq!(actual.instructions_executed, 1);
    assert!(actual.final_state.flags.of && actual.final_state.flags.sf);
    assert_eq!(engine.link_metrics.flag_spills_elided, 0);

    let original = conditional_edge_loop(8);
    let mut patched = original.clone();
    patched[22..25].copy_from_slice(&[0x41, 0x03, 0x10]); // add edx,[r8]
    let rwx = MemoryPermissions::READ_WRITE_EXECUTE;
    let mut engine = conditional_edge_engine(true, true);
    let mut memory = link_memory(&original, rwx);
    let result = engine.run(&mut link_cpu(), &mut memory, 128);
    assert_eq!(outcome(result, &memory), interpreted(&original, rwx, 128));
    let retired = engine.link_metrics.targets_retired;
    memory.write_bytes(ENTRY + 22, &patched[22..25]).unwrap();
    let mut cpu = link_cpu();
    cpu.set(Register::R8, 0x9000);
    let expected = interpreted_with_cpu(cpu.clone(), &patched, rwx, 128);
    let result = engine.run(&mut cpu, &mut memory, 128);
    let actual = outcome(result, &memory);
    assert_eq!(actual, expected);
    assert_eq!(actual.exit_reason, ExitReason::MemoryFault(MemoryError::UnmappedAddress(0x9000)));
    assert_eq!(actual.instructions_executed, 5);
    assert_eq!(actual.final_state.rip, ENTRY + 22);
    assert_eq!(actual.final_state.flags, RFlags { zf: true, pf: true, ..Default::default() });
    assert!(engine.link_metrics.targets_retired > retired);
}

#[test]
fn cross_edge_compare_fault_after_a_warmed_full_writer_sees_the_new_flags() {
    let mut code = conditional_edge_loop(8);
    code[21] = 10; // B JMP now skips the longer A path.
    code.splice(25..28, [0x41, 0x03, 0x00, 0x49, 0x83, 0xc0, 4]); // add eax,[r8]; add r8,4
    code[36] = 0xe4; // backedge from byte 37 to L at byte 9
    let rx = MemoryPermissions::READ_EXECUTE;
    let mut cpu = link_cpu();
    cpu.set(Register::R8, LINK_DATA + 56);
    let expected = interpreted_with_cpu(cpu.clone(), &code, rx, 128);
    for native_publication in [false, true] {
        let mut engine = conditional_edge_engine(true, native_publication);
        let mut memory = link_memory(&code, rx);
        let result = engine.run(&mut cpu.clone(), &mut memory, 128);
        let actual = outcome(result, &memory);
        assert_eq!(actual, expected);
        assert_eq!(actual.exit_reason, ExitReason::MemoryFault(MemoryError::UnmappedAddress(LINK_DATA + 64)));
        assert_eq!(actual.instructions_executed, 34);
        assert_eq!(actual.final_state.rip, ENTRY + 25);
        assert_eq!(actual.final_state.get(Register::Rax), 0x7a78_7678);
        assert_eq!(actual.final_state.get(Register::Rdx), 1);
        assert_eq!(actual.final_state.flags, RFlags::default());
        assert!(engine.link_metrics.flag_spills_elided > 0);
    }
}

#[test]
fn cross_edge_compare_self_link_rematerializes_the_latest_64_bit_result() {
    // CMP RAX,RBX; JNE to CMP; HLT. The loop redefines every flag at each
    // target entry; the final budget exit must expose the most recent CMP.
    let code = [0x48, 0x39, 0xd8, 0x75, 0xfb, HLT];
    let rx = MemoryPermissions::READ_EXECUTE;
    for (left, right) in [(0, u64::MAX), (1_u64 << 63, 1), (i64::MAX as u64, u64::MAX), (0x10, 1), (5, 5)] {
        let mut cpu = link_cpu();
        cpu.set(Register::Rax, left);
        cpu.set(Register::Rbx, right);
        let mut engine = conditional_edge_engine(true, true);
        for budget in [1, 2, 15, 16, 17, 31, 32, 33, 100, 101] {
            let expected = interpreted_with_cpu(cpu.clone(), &code, rx, budget);
            let mut memory = link_memory(&code, rx);
            let result = engine.run(&mut cpu.clone(), &mut memory, budget);
            assert_eq!(outcome(result, &memory), expected, "left={left:#x}, right={right:#x}, budget={budget}");
        }
        assert_eq!(engine.link_metrics.flag_spills_elided > 0, left != right);
    }
}

#[test]
fn cross_edge_compare_observes_code_written_during_the_same_execution() {
    // Four iterations train both branches of the CMP EDX,1 at byte 25.
    // On the fifth iteration, replace B's ADD EDX,1 with ADC EDX,0 through
    // a checked guest write, then jump to the already translated CMP block.
    // The new first instruction reads the borrow while the old one overwrote it.
    let code = [
        0xb9, 8, 0, 0, 0, 0x31, 0xc0, 0x31, 0xd2, // setup
        0x83, 0xf9, 4, 0x75, 11, // L: cmp ecx,4; jne source at 25
        0x66, 0xc7, 0x05, 8, 0, 0, 0, 0xd2, 0, // mov word [rip+8],0x00d2 at 31
        0xeb, 0, // jump to source at 25 (a separate translated block)
        0x83, 0xfa, 1, 0x74, 8, // source: cmp edx,1; je A
        0x83, 0xc2, 1, 0x83, 0xc0, 2, 0xeb, 6, // B: edx++; eax+=2; jmp join
        0x83, 0xc2, 0xff, 0x83, 0xc0, 1, // A: edx--; eax+=1
        0x83, 0xe9, 1, 0x75, 0xd8, HLT, // join: ecx--; jne L; hlt
    ];
    let rwx = MemoryPermissions::READ_WRITE_EXECUTE;
    let mut reference_memory = link_memory(&code, rwx);
    let reference = crate::cpu::Interpreter::new(link_cpu(), &mut reference_memory, 128).run();
    let expected = outcome(reference, &reference_memory);
    assert_eq!(expected.instructions_executed, 74);
    assert_eq!(expected.final_state.get(Register::Rax), 12);
    assert_eq!(expected.final_state.get(Register::Rdx), 0);
    assert_eq!(reference_memory.read_u16(ENTRY + 31).unwrap(), 0x00d2);
    for native_publication in [false, true] {
        let mut engine = conditional_edge_engine(true, native_publication);
        let mut memory = link_memory(&code, rwx);
        let result = engine.run(&mut link_cpu(), &mut memory, 128);
        assert_eq!(outcome(result, &memory), expected);
        assert_eq!(memory.read_u16(ENTRY + 31).unwrap(), 0x00d2);
        assert!(engine.link_metrics.targets_retired > 0);
        assert!(engine.link_metrics.flag_spills_elided > 0);
    }
}
