// SPDX-License-Identifier: GPL-3.0-or-later

//! Structured run-time loop lowering for the bounded compute fixture ABI.
//!
//! The main lifter is a single-assignment, straight-line lifter. This module
//! handles the complementary structured-control-flow subset by emitting
//! mutable per-lane state directly. It intentionally accepts only reducible
//! branch nests whose targets and exits can be proven from the instruction
//! stream; every other shape is left to the caller as a verification failure.

use std::collections::BTreeMap;
use std::fmt::Write;

use xenora_decoder::{
    BufferLoadWidth, BufferStoreWidth, CompareRelation, DecodedInstruction, Instruction,
    ScalarAluOp, ScalarImmediateOp, ScalarSource, ScalarUnaryOp, Signedness, VectorAluOp,
    VectorSource,
};

use crate::{CompileError, CompiledShader, ComputeOutputMemory, ENTRY_POINT};

const VCC_LO: usize = 106;
const EXEC_LO: usize = 126;

type CompileResult<T> = Result<T, CompileError>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BranchKind {
    Always,
    SccZero,
    VccZero,
    ExecZero,
    ExecNonzero,
}

#[derive(Clone, Copy, Debug)]
struct Branch {
    kind: BranchKind,
    target: usize,
}

#[derive(Clone, Copy, Debug)]
struct LoopInfo {
    header: usize,
    latch: usize,
    exit: usize,
    /// Forward branch inside a while-shape loop that exits to `exit`.
    escape: Option<usize>,
    conditional_latch: bool,
}

struct Emitter<'a> {
    decoded: &'a [DecodedInstruction],
    offsets: BTreeMap<usize, usize>,
    loops: BTreeMap<usize, LoopInfo>,
    ir: String,
    msl: String,
    temp_counter: usize,
}

fn verify(offset: usize, reason: &'static str) -> CompileError {
    CompileError::Verify { offset, reason }
}

fn branch_of(instruction: Instruction) -> Option<Branch> {
    match instruction {
        Instruction::Branch { target } => Some(Branch {
            kind: BranchKind::Always,
            target,
        }),
        Instruction::BranchSccZero { target } => Some(Branch {
            kind: BranchKind::SccZero,
            target,
        }),
        Instruction::BranchVccZero { target } => Some(Branch {
            kind: BranchKind::VccZero,
            target,
        }),
        Instruction::BranchExecZero { target } => Some(Branch {
            kind: BranchKind::ExecZero,
            target,
        }),
        Instruction::BranchExecNonzero { target } => Some(Branch {
            kind: BranchKind::ExecNonzero,
            target,
        }),
        _ => None,
    }
}

fn target_index(
    offsets: &BTreeMap<usize, usize>,
    offset: usize,
    target: usize,
) -> CompileResult<usize> {
    offsets
        .get(&target)
        .copied()
        .ok_or_else(|| verify(offset, "branch target must be an instruction boundary"))
}

fn indentation(level: usize) -> &'static str {
    match level {
        0 => "",
        1 => "    ",
        2 => "        ",
        3 => "            ",
        4 => "                ",
        _ => "                    ",
    }
}

fn push_line(output: &mut String, level: usize, line: &str) {
    output.push_str(indentation(level));
    output.push_str(line);
    output.push('\n');
}

fn unsigned_literal(value: u32) -> String {
    format!("0x{value:08x}u")
}

fn ballot(value: &str) -> String {
    format!("xenora_ballot32({value})")
}

fn mask_test(value: &str) -> String {
    format!("metal::simd_any({value})")
}

fn signed(expression: &str) -> String {
    format!("as_type<int>({expression})")
}

fn compare_expression(
    relation: CompareRelation,
    signedness: Signedness,
    left: &str,
    right: &str,
) -> CompileResult<String> {
    let (left, right) = if signedness == Signedness::Signed {
        (signed(left), signed(right))
    } else {
        (left.to_owned(), right.to_owned())
    };
    let operator = match relation {
        CompareRelation::Less => "<",
        CompareRelation::Equal => "==",
        CompareRelation::LessOrEqual => "<=",
        CompareRelation::Greater => ">",
        CompareRelation::NotEqual => "!=",
        CompareRelation::GreaterOrEqual => ">=",
        _ => {
            return Err(CompileError::Verify {
                offset: 0,
                reason: "compare relation is outside the structured-loop subset",
            });
        }
    };
    Ok(format!("({left} {operator} {right})"))
}

fn scalar_register_source(source: ScalarSource) -> Option<u8> {
    match source {
        ScalarSource::Register(register) => Some(register),
        ScalarSource::Immediate(_) => None,
    }
}

fn scalar_immediate_source(source: ScalarSource) -> Option<u32> {
    match source {
        ScalarSource::Immediate(value) => Some(value),
        ScalarSource::Register(_) => None,
    }
}

fn vector_register_source(source: VectorSource) -> Option<u8> {
    match source {
        VectorSource::Register(register) => Some(register),
        _ => None,
    }
}

/// A deliberately small, inspectable termination proof for the initial
/// structured-loop subset. Uniform loops must count an SGPR down by one and
/// test that same counter; divergent loops must do the same lane-wise in a
/// VGPR and feed the compare through `s_and_saveexec_b32`. The counter update
/// must be outside every nested forward-control region. This rejects the
/// classic `x = x + 0` non-progress loop rather than emitting a guard that
/// would change shader semantics.
fn prove_loop_termination(decoded: &[DecodedInstruction], info: LoopInfo) -> bool {
    let escape_index = info.escape.unwrap_or(info.latch);
    let escape_branch = branch_of(decoded[escape_index].instruction);
    let latch_branch = branch_of(decoded[info.latch].instruction);
    let (Some(escape), Some(latch)) = (escape_branch, latch_branch) else {
        return false;
    };

    // Counter updates after the join of every nested forward region are
    // wave-level loop instructions in this structured subset. A branch straight
    // to the loop exit is the escape itself and does not nest the update.
    let mut control_floor = info.header;
    for index in info.header..info.latch {
        let Some(branch) = branch_of(decoded[index].instruction) else {
            continue;
        };
        if Some(index) == info.escape {
            continue;
        }
        if let Ok(target) =
            decoded.binary_search_by_key(&branch.target, |instruction| instruction.offset)
            && target > index
        {
            control_floor = control_floor.max(target);
        }
    }

    let uniform = matches!(escape.kind, BranchKind::SccZero)
        || (info.conditional_latch && matches!(latch.kind, BranchKind::SccZero));
    if uniform {
        let mut proof = None::<(u8, bool)>;
        for (index, instruction) in decoded
            .iter()
            .enumerate()
            .take(info.latch)
            .skip(info.header)
        {
            if let Instruction::ScalarAlu {
                op: ScalarAluOp::SubU32,
                dst,
                src0,
                src1,
            } = instruction.instruction
                && scalar_register_source(src0) == Some(dst)
                && scalar_immediate_source(src1) == Some(1)
                && index >= control_floor
            {
                if proof.is_some() {
                    return false;
                }
                // The boolean records whether the update has been seen; the
                // compare still has to be found below.
                proof = Some((dst, true));
            }
        }
        let Some((counter, _)) = proof else {
            return false;
        };
        for instruction in decoded.iter().take(info.latch).skip(info.header) {
            let writes_counter = match instruction.instruction {
                Instruction::ScalarAlu { dst, .. } | Instruction::ScalarImmediate { dst, .. } => {
                    dst == counter
                }
                Instruction::ScalarUnary { dst, .. } => dst == counter,
                Instruction::ScalarBufferLoad { dst, dwords, .. } => {
                    counter >= dst && counter < dst.saturating_add(dwords)
                }
                _ => false,
            };
            let is_proof_update = matches!(
                instruction.instruction,
                Instruction::ScalarAlu {
                    op: ScalarAluOp::SubU32,
                    dst,
                    src0,
                    src1,
                } if dst == counter
                    && scalar_register_source(src0) == Some(counter)
                    && scalar_immediate_source(src1) == Some(1)
            );
            if writes_counter && !is_proof_update {
                return false;
            }
        }
        let compare_index = if info.conditional_latch {
            info.latch.checked_sub(1)
        } else {
            info.escape.and_then(|escape| escape.checked_sub(1))
        };
        let Some(compare_index) = compare_index else {
            return false;
        };
        if compare_index < control_floor {
            return false;
        }
        return match decoded[compare_index].instruction {
            Instruction::ScalarImmediateCompare { op, src, simm16 }
                if src == counter && simm16 == 0 =>
            {
                if info.conditional_latch {
                    // A backward `s_cbranch_scc0` continues while the counter is
                    // not yet zero.
                    op.relation() == CompareRelation::Equal
                } else {
                    // A forward exit on SCC zero leaves once the counter no
                    // longer exceeds/zero-differs from zero.
                    matches!(
                        op.relation(),
                        CompareRelation::Greater | CompareRelation::NotEqual
                    )
                }
            }
            _ => false,
        };
    }

    if !(matches!(escape.kind, BranchKind::ExecZero)
        || (info.conditional_latch && matches!(latch.kind, BranchKind::ExecNonzero)))
    {
        return false;
    }
    let mut proof = None::<(u8, u8)>;
    for (index, instruction) in decoded
        .iter()
        .enumerate()
        .take(info.latch)
        .skip(info.header)
    {
        if let Instruction::VectorAlu {
            op: VectorAluOp::SubNcU32,
            dst,
            src0,
            src1,
        } = instruction.instruction
            && vector_register_source(src0) == Some(dst)
            && index >= control_floor
        {
            if proof.is_some() {
                return false;
            }
            proof = Some((dst, src1));
        }
    }
    let Some((counter, one)) = proof else {
        return false;
    };
    for instruction in decoded.iter().take(info.latch).skip(info.header) {
        let writes_counter = match instruction.instruction {
            Instruction::MoveB32 { dst, .. }
            | Instruction::VectorAlu { dst, .. }
            | Instruction::VectorAluVop3 { dst, .. } => dst == counter,
            _ => false,
        };
        let is_proof_update = matches!(
            instruction.instruction,
            Instruction::VectorAlu {
                op: VectorAluOp::SubNcU32,
                dst,
                src0,
                ..
            } if dst == counter && vector_register_source(src0) == Some(counter)
        );
        if writes_counter && !is_proof_update {
            return false;
        }
    }
    let one_is_constant =
        decoded[..info.header].iter().any(|instruction| {
            matches!(
                instruction.instruction,
                Instruction::MoveB32 { dst, src: VectorSource::Immediate(1) } if dst == one
            )
        }) && !(info.header..info.latch).any(|index| match decoded[index].instruction {
            Instruction::MoveB32 { dst, .. }
            | Instruction::VectorAlu { dst, .. }
            | Instruction::VectorAluVop3 { dst, .. } => dst == one,
            _ => false,
        });
    if !one_is_constant {
        return false;
    }
    let mut saw_compare = false;
    let mut saw_exec_update = false;
    for index in info.header..=info.latch {
        match decoded[index].instruction {
            Instruction::VectorCompare { op, src0, src1 }
                if vector_register_source(src0) == Some(counter)
                    && src1 != counter
                    && op.semantics().width == 32
                    && op.semantics().signedness == Signedness::Unsigned
                    && matches!(
                        op.relation(),
                        CompareRelation::Greater | CompareRelation::NotEqual
                    ) =>
            {
                // The zero register must have been initialized to zero before
                // the loop and must stay constant inside it.
                let zero = src1;
                let zero_is_constant = decoded[..info.header].iter().any(|instruction| {
                    matches!(
                        instruction.instruction,
                        Instruction::MoveB32 { dst, src: VectorSource::Immediate(0) } if dst == zero
                    )
                }) && !(info.header..info.latch).any(|update| match decoded
                    [update]
                    .instruction
                {
                    Instruction::MoveB32 { dst, .. }
                    | Instruction::VectorAlu { dst, .. }
                    | Instruction::VectorAluVop3 { dst, .. } => dst == zero,
                    _ => false,
                });
                saw_compare |= zero_is_constant && index >= control_floor;
            }
            Instruction::ScalarUnary {
                op: ScalarUnaryOp::AndSaveExecB32,
                src: ScalarSource::Register(register),
                ..
            } if usize::from(register) == VCC_LO && saw_compare => {
                saw_exec_update = true;
            }
            _ => {}
        }
    }
    saw_compare && saw_exec_update
}

impl<'a> Emitter<'a> {
    fn new(decoded: &'a [DecodedInstruction]) -> CompileResult<Self> {
        let offsets = decoded
            .iter()
            .enumerate()
            .map(|(index, instruction)| (instruction.offset, index))
            .collect::<BTreeMap<_, _>>();
        let mut loops = BTreeMap::new();
        let mut ranges = Vec::new();
        for (index, instruction) in decoded.iter().enumerate() {
            let Some(branch) = branch_of(instruction.instruction) else {
                continue;
            };
            let target = target_index(&offsets, instruction.offset, branch.target)?;
            if target > index {
                continue;
            }
            if branch.kind == BranchKind::Always && target == index {
                return Err(verify(
                    instruction.offset,
                    "an unconditional branch to itself is not a structured loop",
                ));
            }
            let exit = index + 1;
            if exit >= decoded.len() {
                return Err(verify(
                    instruction.offset,
                    "loop latch has no fall-through exit",
                ));
            }
            let (escape, conditional_latch) = if branch.kind == BranchKind::Always {
                let mut escapes = Vec::new();
                for (inner, inner_instruction) in
                    decoded.iter().enumerate().take(index).skip(target)
                {
                    let Some(inner_branch) = branch_of(inner_instruction.instruction) else {
                        continue;
                    };
                    if inner_branch.kind == BranchKind::Always {
                        continue;
                    }
                    let inner_target =
                        target_index(&offsets, inner_instruction.offset, inner_branch.target)?;
                    if inner_target == exit {
                        escapes.push(inner);
                    }
                }
                match escapes.as_slice() {
                    [escape] => (Some(*escape), false),
                    [] => {
                        return Err(verify(
                            instruction.offset,
                            "a backward branch needs one structured runtime exit test",
                        ));
                    }
                    _ => {
                        return Err(verify(
                            decoded[escapes[1]].offset,
                            "multiple loop exit branches are outside the structured subset",
                        ));
                    }
                }
            } else {
                (None, true)
            };
            for (inner, inner_instruction) in
                decoded.iter().enumerate().take(index + 1).skip(target)
            {
                if let Some(inner_branch) = branch_of(inner_instruction.instruction) {
                    let inner_target =
                        target_index(&offsets, inner_instruction.offset, inner_branch.target)?;
                    if inner_target < target && inner != index {
                        return Err(verify(
                            inner_instruction.offset,
                            "nested or crossing backward branches are outside the structured subset",
                        ));
                    }
                    if inner_target > index && Some(inner) != escape {
                        return Err(verify(
                            inner_instruction.offset,
                            "a branch escapes the middle of a loop",
                        ));
                    }
                }
            }
            if ranges
                .iter()
                .any(|(start, end)| target < *end && index > *start)
            {
                return Err(verify(
                    instruction.offset,
                    "overlapping backward branches are irreducible",
                ));
            }
            ranges.push((target, index));
            loops.insert(
                target,
                LoopInfo {
                    header: target,
                    latch: index,
                    exit,
                    escape,
                    conditional_latch,
                },
            );
        }
        for info in loops.values() {
            if !prove_loop_termination(decoded, *info) {
                return Err(verify(
                    decoded[info.latch].offset,
                    "runtime loop termination is not provable in the structured subset",
                ));
            }
        }
        for info in loops.values() {
            let escape_kind = info
                .escape
                .and_then(|escape| branch_of(decoded[escape].instruction))
                .map(|branch| branch.kind);
            let latch_kind = branch_of(decoded[info.latch].instruction).map(|branch| branch.kind);
            let mut divergent = matches!(
                escape_kind,
                Some(BranchKind::ExecZero | BranchKind::ExecNonzero)
            ) || (info.conditional_latch
                && matches!(
                    latch_kind,
                    Some(BranchKind::ExecZero | BranchKind::ExecNonzero)
                ));
            for instruction in decoded.iter().take(info.latch + 1).skip(info.header) {
                if matches!(
                    instruction.instruction,
                    Instruction::ScalarUnary {
                        op: ScalarUnaryOp::AndSaveExecB32
                            | ScalarUnaryOp::OrSaveExecB32
                            | ScalarUnaryOp::XorSaveExecB32
                            | ScalarUnaryOp::Andn1SaveExecB32,
                        ..
                    } | Instruction::VectorCompare { .. }
                        | Instruction::VectorCompareVop3 { .. }
                        | Instruction::VectorCompareVop3Pair { .. }
                ) {
                    divergent = true;
                }
                if divergent
                    && matches!(
                        instruction.instruction,
                        Instruction::BufferLoad { .. }
                            | Instruction::BufferStore { .. }
                            | Instruction::WaitLoad
                            | Instruction::WaitStore
                    )
                {
                    return Err(verify(
                        instruction.offset,
                        "memory in a potentially divergent loop is not verifiable",
                    ));
                }
                if divergent && matches!(instruction.instruction, Instruction::Barrier) {
                    return Err(verify(
                        instruction.offset,
                        "s_barrier inside a potentially divergent loop is not verifiable",
                    ));
                }
                if matches!(instruction.instruction, Instruction::Barrier) {
                    return Err(verify(
                        instruction.offset,
                        "s_barrier inside a runtime loop is outside the initial structured subset",
                    ));
                }
            }
            let _ = divergent;
        }
        Ok(Self {
            decoded,
            offsets,
            loops,
            ir: String::new(),
            msl: String::new(),
            temp_counter: 0,
        })
    }

    fn emit(mut self) -> CompileResult<CompiledShader> {
        let disassembly = self
            .decoded
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>();
        self.emit_range(0, self.decoded.len(), 1)?;
        if self
            .decoded
            .last()
            .is_none_or(|last| !matches!(last.instruction, Instruction::EndProgram))
        {
            return Err(verify(0, "structured-loop kernel must end with s_endpgm"));
        }
        let body = self.msl;
        let msl = format!(
            "#include <metal_stdlib>\nusing namespace metal;\nstatic inline uint xenora_ballot32(bool value) {{\n    return uint(static_cast<metal::simd_vote::vote_t>(metal::simd_ballot(value)));\n}}\nkernel void {ENTRY_POINT}(\n    device const uint* input [[buffer(0)]],\n    device uint* output [[buffer(1)]],\n    uint index [[thread_position_in_grid]]) {{\n    uint v[256] = {{}};\n    uint s[128] = {{}};\n    bool xenora_vcc = false;\n    bool xenora_exec = true;\n    bool xenora_scc = false;\n{body}}}\n"
        );
        Ok(CompiledShader {
            disassembly,
            ir: self.ir,
            msl,
            compute_output: Some(ComputeOutputMemory::LaneLocal),
            graphics_constant_buffer_bytes: [0; 4],
            graphics_vertex_constant_buffer_bytes: [0; 4],
            graphics_fragment_constant_buffer_bytes: [0; 4],
            graphics_color_count: 0,
            graphics_writes_depth: false,
            graphics_uses_texture: false,
            graphics_texture_mask: 0,
            graphics_sampler_mask: 0,
            graphics_texture_kinds: [None; 4],
            graphics_vertex_texture_kinds: [None; 4],
            graphics_vertex_texture_mask: 0,
            graphics_vertex_sampler_mask: 0,
            graphics_comparison_sampler_mask: 0,
            graphics_vertex_comparison_sampler_mask: 0,
            graphics_implicit_comparison_texture_mask: 0,
            graphics_vertex_uses_lod_bias: false,
            graphics_uses_instance_attributes: false,
            graphics_uses_lod_bias: false,
        })
    }

    fn emit_range(&mut self, start: usize, end: usize, level: usize) -> CompileResult<()> {
        self.emit_range_in(start, end, level, None)
    }

    fn emit_range_in(
        &mut self,
        start: usize,
        end: usize,
        level: usize,
        active_loop_header: Option<usize>,
    ) -> CompileResult<()> {
        let mut pc = start;
        while pc < end {
            if Some(pc) != active_loop_header
                && let Some(info) = self.loops.get(&pc).copied()
            {
                if info.latch >= end {
                    return Err(verify(
                        self.decoded[pc].offset,
                        "loop extends across a structured region boundary",
                    ));
                }
                self.emit_loop(info, level)?;
                pc = info.exit;
                continue;
            }
            let instruction = self.decoded[pc];
            if let Some(branch) = branch_of(instruction.instruction) {
                let target = target_index(&self.offsets, instruction.offset, branch.target)?;
                if target > pc {
                    if branch.kind == BranchKind::Always {
                        return Err(verify(
                            instruction.offset,
                            "unstructured forward branch outside an else region",
                        ));
                    }
                    pc = self.emit_forward_region(pc, target, end, level, branch)?;
                    continue;
                }
                return Err(verify(instruction.offset, "unstructured backward branch"));
            }
            self.emit_instruction(pc, level)?;
            pc += 1;
        }
        Ok(())
    }

    fn emit_loop(&mut self, info: LoopInfo, level: usize) -> CompileResult<()> {
        let header_offset = self.decoded[info.header].offset;
        let _ = writeln!(
            self.ir,
            "{header_offset:04x}: structured runtime loop {}..{}",
            info.header, info.latch
        );
        if let Some(escape) = info.escape {
            push_line(&mut self.msl, level, "while (true) {");
            self.emit_range_in(info.header, escape, level + 1, Some(info.header))?;
            let exit_condition = self.branch_jump_condition(escape)?;
            push_line(
                &mut self.msl,
                level + 1,
                &format!("if ({exit_condition}) {{ break; }}"),
            );
            self.emit_range_in(escape + 1, info.latch, level + 1, Some(info.header))?;
            push_line(&mut self.msl, level, "}");
        } else if info.conditional_latch {
            push_line(&mut self.msl, level, "do {");
            self.emit_range_in(info.header, info.latch, level + 1, Some(info.header))?;
            let continue_condition = self.branch_jump_condition(info.latch)?;
            push_line(
                &mut self.msl,
                level,
                &format!("}} while ({continue_condition});"),
            );
        } else {
            return Err(verify(
                self.decoded[info.latch].offset,
                "loop latch is not structured",
            ));
        }
        Ok(())
    }

    fn emit_forward_region(
        &mut self,
        branch_index: usize,
        target: usize,
        end: usize,
        level: usize,
        branch: Branch,
    ) -> CompileResult<usize> {
        let _ = branch;
        if target > end {
            return Err(verify(
                self.decoded[branch_index].offset,
                "forward branch crosses a structured region boundary",
            ));
        }
        if target == branch_index + 1 {
            return Err(verify(
                self.decoded[branch_index].offset,
                "empty runtime branch region",
            ));
        }
        let mut join = target;
        let mut else_start = None;
        if target > branch_index + 1
            && let Some(skip) = branch_of(self.decoded[target - 1].instruction)
            && skip.kind == BranchKind::Always
        {
            let skip_target =
                target_index(&self.offsets, self.decoded[target - 1].offset, skip.target)?;
            if skip_target > target && skip_target <= end {
                join = skip_target;
                else_start = Some(target);
            }
        }
        let condition = self.branch_fallthrough_condition(branch_index)?;
        push_line(&mut self.msl, level, &format!("if ({condition}) {{"));
        if let Some(else_start) = else_start {
            self.emit_range(branch_index + 1, target - 1, level + 1)?;
            push_line(&mut self.msl, level, "} else {");
            self.emit_range(else_start, join, level + 1)?;
        } else {
            self.emit_range(branch_index + 1, target, level + 1)?;
        }
        push_line(&mut self.msl, level, "}");
        Ok(join)
    }

    fn branch_jump_condition(&self, index: usize) -> CompileResult<String> {
        let branch = branch_of(self.decoded[index].instruction)
            .ok_or_else(|| verify(self.decoded[index].offset, "expected a branch"))?;
        Ok(match branch.kind {
            BranchKind::SccZero => "!xenora_scc".to_owned(),
            BranchKind::VccZero => format!("!{}", mask_test("xenora_vcc")),
            BranchKind::ExecZero => format!("!{}", mask_test("xenora_exec")),
            BranchKind::ExecNonzero => mask_test("xenora_exec"),
            BranchKind::Always => "true".to_owned(),
        })
    }

    fn branch_fallthrough_condition(&self, index: usize) -> CompileResult<String> {
        let branch = branch_of(self.decoded[index].instruction)
            .ok_or_else(|| verify(self.decoded[index].offset, "expected a branch"))?;
        Ok(match branch.kind {
            BranchKind::SccZero => "xenora_scc".to_owned(),
            BranchKind::VccZero => mask_test("xenora_vcc"),
            BranchKind::ExecZero => mask_test("xenora_exec"),
            BranchKind::ExecNonzero => format!("!{}", mask_test("xenora_exec")),
            BranchKind::Always => "false".to_owned(),
        })
    }

    fn vector_source(&self, source: VectorSource, offset: usize) -> CompileResult<String> {
        match source {
            VectorSource::Register(register) => Ok(format!("v[{register}]")),
            VectorSource::Scalar(register) => self.scalar_register(register, offset),
            VectorSource::Immediate(bits) => Ok(unsigned_literal(bits)),
            VectorSource::Dpp(_) => Err(verify(
                offset,
                "DPP-modified sources are outside the structured-loop subset",
            )),
        }
    }

    fn scalar_register(&self, register: u8, offset: usize) -> CompileResult<String> {
        match usize::from(register) {
            VCC_LO => Ok(ballot("xenora_vcc")),
            EXEC_LO => Ok(ballot("xenora_exec")),
            0..=105 | 108..=127 => Ok(format!("s[{register}]")),
            _ => Err(verify(
                offset,
                "scalar register is outside the structured-loop subset",
            )),
        }
    }

    fn scalar_source(&self, source: ScalarSource, offset: usize) -> CompileResult<String> {
        match source {
            ScalarSource::Register(register) => self.scalar_register(register, offset),
            ScalarSource::Immediate(bits) => Ok(unsigned_literal(bits)),
        }
    }

    fn write_scalar(
        &mut self,
        dst: u8,
        value: String,
        offset: usize,
        level: usize,
    ) -> CompileResult<()> {
        match usize::from(dst) {
            EXEC_LO => {
                let lane = "(index & 31u)";
                push_line(
                    &mut self.msl,
                    level,
                    &format!("xenora_exec = (({value} >> {lane}) & 1u) != 0u;"),
                );
            }
            VCC_LO => {
                let lane = "(index & 31u)";
                push_line(
                    &mut self.msl,
                    level,
                    &format!("xenora_vcc = (({value} >> {lane}) & 1u) != 0u;"),
                );
            }
            0..=105 | 108..=127 => {
                push_line(&mut self.msl, level, &format!("s[{dst}] = {value};"));
            }
            _ => {
                return Err(verify(
                    offset,
                    "scalar destination is outside the structured-loop subset",
                ));
            }
        }
        Ok(())
    }

    fn emit_instruction(&mut self, index: usize, level: usize) -> CompileResult<()> {
        let instruction = self.decoded[index];
        let offset = instruction.offset;
        let line = match instruction.instruction {
            Instruction::EndProgram => None,
            Instruction::WaitLoad | Instruction::WaitScalarLoad | Instruction::WaitStore => None,
            Instruction::BufferLoad {
                data,
                index: buffer_index,
                resource,
                width,
            } => {
                if resource != 0 || buffer_index != 0 || width != BufferLoadWidth::Dword {
                    return Err(verify(
                        offset,
                        "only lane-local dword input loads are supported in structured loops",
                    ));
                }
                Some(format!("if (xenora_exec) {{ v[{data}] = input[index]; }}"))
            }
            Instruction::BufferStore {
                data,
                index: buffer_index,
                resource,
                width,
            } => {
                if resource != 4 || buffer_index != 0 || width != BufferStoreWidth::Dword {
                    return Err(verify(
                        offset,
                        "only lane-local dword output stores are supported in structured loops",
                    ));
                }
                Some(format!("if (xenora_exec) {{ output[index] = v[{data}]; }}"))
            }
            Instruction::ScalarBufferLoad {
                dst,
                resource,
                offset: immediate,
                soffset,
                dwords,
            } => {
                if resource != 0 || soffset.is_some() || immediate % 4 != 0 {
                    return Err(verify(
                        offset,
                        "scalar buffer load is outside the bounded structured-loop ABI",
                    ));
                }
                let word = immediate / 4;
                for component in 0..dwords {
                    let register = dst.checked_add(component).ok_or_else(|| {
                        verify(
                            offset,
                            "scalar load destination exceeds the fixture register file",
                        )
                    })?;
                    push_line(
                        &mut self.msl,
                        level,
                        &format!("s[{register}] = input[{}];", word + u32::from(component)),
                    );
                }
                None
            }
            Instruction::MoveB32 { dst, src } => {
                let source = self.vector_source(src, offset)?;
                Some(format!("if (xenora_exec) {{ v[{dst}] = {source}; }}"))
            }
            Instruction::VectorAlu {
                op,
                dst,
                src0,
                src1,
            } => {
                let left = self.vector_source(src0, offset)?;
                let right = format!("v[{src1}]");
                let expression = match op {
                    VectorAluOp::AddNcU32 => format!("{left} + {right}"),
                    VectorAluOp::SubNcU32 => format!("{left} - {right}"),
                    VectorAluOp::SubrevNcU32 => format!("{right} - {left}"),
                    VectorAluOp::AndB32 => format!("{left} & {right}"),
                    VectorAluOp::OrB32 => format!("{left} | {right}"),
                    VectorAluOp::XorB32 | VectorAluOp::XnorB32 => {
                        let xor = format!("{left} ^ {right}");
                        if op == VectorAluOp::XnorB32 {
                            format!("~({xor})")
                        } else {
                            xor
                        }
                    }
                    VectorAluOp::LshlrevB32 => format!("{right} << ({left} & 31u)"),
                    VectorAluOp::LshrrevB32 => format!("{right} >> ({left} & 31u)"),
                    VectorAluOp::AshrrevI32 => {
                        format!("as_type<uint>({} >> ({left} & 31u))", signed(&right))
                    }
                    _ => {
                        return Err(verify(
                            offset,
                            "vector ALU operation is outside the structured-loop subset",
                        ));
                    }
                };
                Some(format!("if (xenora_exec) {{ v[{dst}] = {expression}; }}"))
            }
            Instruction::VectorAluVop3 {
                op: xenora_decoder::VectorAluVop3Op::AddNcU32,
                dst,
                src0,
                src1,
            } => Some(format!(
                "if (xenora_exec) {{ v[{dst}] = v[{src0}] + v[{src1}]; }}"
            )),
            Instruction::VectorCompare { op, src0, src1 } => {
                if op.semantics().width != 32 {
                    return Err(verify(
                        offset,
                        "only 32-bit vector compares are supported in structured loops",
                    ));
                }
                let left = self.vector_source(src0, offset)?;
                let right = format!("v[{src1}]");
                let comparison =
                    compare_expression(op.relation(), op.semantics().signedness, &left, &right)
                        .map_err(|_| {
                            verify(
                                offset,
                                "vector compare is outside the structured-loop subset",
                            )
                        })?;
                Some(format!("xenora_vcc = xenora_exec && {comparison};"))
            }
            Instruction::ScalarUnary { op, dst, src } => {
                self.emit_scalar_unary(op, dst, src, offset, level)?;
                None
            }
            Instruction::ScalarAlu {
                op,
                dst,
                src0,
                src1,
            } => {
                let left = self.scalar_source(src0, offset)?;
                let right = self.scalar_source(src1, offset)?;
                let (expression, flag) = match op {
                    ScalarAluOp::AddU32 | ScalarAluOp::AddI32 => (
                        format!("{left} + {right}"),
                        Some(format!("({left} > ~{right})")),
                    ),
                    ScalarAluOp::SubU32 | ScalarAluOp::SubI32 => (
                        format!("{left} - {right}"),
                        Some(format!("({left} < {right})")),
                    ),
                    ScalarAluOp::AndB32 => (format!("{left} & {right}"), None),
                    ScalarAluOp::OrB32 => (format!("{left} | {right}"), None),
                    ScalarAluOp::XorB32 => (format!("{left} ^ {right}"), None),
                    ScalarAluOp::Andn2B32 => (format!("{left} & !{right}"), None),
                    ScalarAluOp::MulI32 => (format!("{left} * {right}"), None),
                    _ => {
                        return Err(verify(
                            offset,
                            "scalar ALU operation is outside the structured-loop subset",
                        ));
                    }
                };
                self.temp_counter += 1;
                let temp = format!("xenora_tmp{}", self.temp_counter);
                push_line(
                    &mut self.msl,
                    level,
                    &format!("uint {temp} = {expression};"),
                );
                if let Some(flag) = flag {
                    push_line(&mut self.msl, level, &format!("xenora_scc = {flag};"));
                } else if matches!(
                    op,
                    ScalarAluOp::AndB32
                        | ScalarAluOp::OrB32
                        | ScalarAluOp::XorB32
                        | ScalarAluOp::Andn2B32
                ) {
                    push_line(&mut self.msl, level, &format!("xenora_scc = {temp} != 0u;"));
                }
                self.write_scalar(dst, temp, offset, level)?;
                None
            }
            Instruction::ScalarImmediate { op, dst, simm16 } => {
                let immediate = i32::from(simm16 as i16) as u32;
                let current = format!("s[{dst}]");
                let expression = match op {
                    ScalarImmediateOp::MovkI32 => unsigned_literal(immediate),
                    ScalarImmediateOp::AddkI32 => {
                        format!("{current} + {}", unsigned_literal(immediate))
                    }
                    ScalarImmediateOp::MulkI32 => {
                        format!("{current} * {}", unsigned_literal(immediate))
                    }
                    ScalarImmediateOp::CmovkI32 => {
                        format!("(xenora_scc ? {} : {current})", unsigned_literal(immediate))
                    }
                };
                self.write_scalar(dst, expression, offset, level)?;
                if op == ScalarImmediateOp::AddkI32 {
                    // The exact carry is immaterial for the loop fixtures that use
                    // small positive counters, but retain precise wrapping semantics.
                    push_line(
                        &mut self.msl,
                        level,
                        &format!("xenora_scc = s[{dst}] < {};", unsigned_literal(immediate)),
                    );
                }
                None
            }
            Instruction::ScalarImmediateCompare { op, src, simm16 } => {
                let signedness = op.semantics().signedness;
                let immediate = if signedness == Signedness::Signed {
                    i32::from(simm16 as i16) as u32
                } else {
                    u32::from(simm16)
                };
                let left = format!("s[{src}]");
                let comparison = compare_expression(
                    op.relation(),
                    signedness,
                    &left,
                    &unsigned_literal(immediate),
                )
                .map_err(|_| verify(offset, "scalar immediate compare is outside the subset"))?;
                Some(format!("xenora_scc = {comparison};"))
            }
            Instruction::ScalarCompare { op, src0, src1 } => {
                if op.width() == 64 {
                    return Err(verify(
                        offset,
                        "64-bit scalar compares are outside the structured-loop subset",
                    ));
                }
                let left = self.scalar_source(src0, offset)?;
                let right = self.scalar_source(src1, offset)?;
                let comparison =
                    compare_expression(op.relation(), op.semantics().signedness, &left, &right)
                        .map_err(|_| {
                            verify(
                                offset,
                                "scalar compare is outside the structured-loop subset",
                            )
                        })?;
                Some(format!("xenora_scc = {comparison};"))
            }
            Instruction::Barrier => {
                return Err(verify(
                    offset,
                    "s_barrier inside a runtime loop is outside the initial structured subset",
                ));
            }
            _ => {
                return Err(verify(
                    offset,
                    "instruction is outside the structured runtime-loop subset",
                ));
            }
        };
        if let Some(line) = line {
            push_line(&mut self.msl, level, &line);
            let _ = writeln!(self.ir, "{offset:04x}: structured {line}");
        }
        Ok(())
    }

    fn emit_scalar_unary(
        &mut self,
        op: ScalarUnaryOp,
        dst: u8,
        src: ScalarSource,
        offset: usize,
        level: usize,
    ) -> CompileResult<()> {
        match op {
            ScalarUnaryOp::MovB32 => {
                let value = self.scalar_source(src, offset)?;
                self.write_scalar(dst, value, offset, level)?;
            }
            ScalarUnaryOp::AndSaveExecB32
            | ScalarUnaryOp::OrSaveExecB32
            | ScalarUnaryOp::XorSaveExecB32
            | ScalarUnaryOp::Andn1SaveExecB32 => {
                let source = self.scalar_source(src, offset)?;
                let lane = "(index & 31u)";
                let source_lane = format!("(({source} >> {lane}) & 1u) != 0u");
                push_line(
                    &mut self.msl,
                    level,
                    &format!("s[{dst}] = xenora_ballot32(xenora_exec);"),
                );
                let combined = match op {
                    ScalarUnaryOp::AndSaveExecB32 => {
                        format!("({source_lane}) && xenora_exec")
                    }
                    ScalarUnaryOp::OrSaveExecB32 => {
                        format!("({source_lane}) || xenora_exec")
                    }
                    ScalarUnaryOp::Andn1SaveExecB32 => {
                        format!("!({source_lane}) && xenora_exec")
                    }
                    _ => format!("({source_lane}) != xenora_exec"),
                };
                push_line(&mut self.msl, level, &format!("xenora_exec = {combined};"));
                push_line(
                    &mut self.msl,
                    level,
                    "xenora_scc = metal::simd_any(xenora_exec);",
                );
            }
            _ => {
                return Err(verify(
                    offset,
                    "scalar unary operation is outside the structured-loop subset",
                ));
            }
        }
        Ok(())
    }
}

/// Verify the definite initialization rules of the mutable runtime-loop
/// representation. The generated kernel cannot use `Option` per register, so
/// it must never turn an architecturally uninitialized register into an
/// implicit zero. Vector writes inside runtime control are additionally
/// required to update a register that was initialized before control flow
/// began: under partial EXEC an inactive lane has no well-defined old value
/// otherwise. The rule is deliberately stricter than general SSA dataflow,
/// but it matches the iteration-carried-countdown subset supported here.
fn verify_runtime_loop_initialization(decoded: &[DecodedInstruction]) -> CompileResult<()> {
    let mut vector_initialized = [false; 256];
    vector_initialized[0] = true; // v0 is the ABI-reserved dispatch index.
    let mut scalar_initialized = [false; 128];
    scalar_initialized[VCC_LO] = true;
    scalar_initialized[EXEC_LO] = true;
    let mut pending_vector = [false; 256];
    let mut pending_scalar = [false; 128];
    let mut control_started = false;

    let vector_error = |offset| verify(offset, "read from uninitialized VGPR");
    let scalar_error = |offset| verify(offset, "read from uninitialized SGPR");
    let vector_write_error =
        |offset| verify(offset, "runtime control writes an uninitialized VGPR");

    let backward_ranges = decoded
        .iter()
        .enumerate()
        .filter_map(|(index, instruction)| {
            branch_of(instruction.instruction).and_then(|branch| {
                if branch.target <= instruction.offset {
                    let target = decoded
                        .binary_search_by_key(&branch.target, |instruction| instruction.offset)
                        .ok()?;
                    Some((target, index))
                } else {
                    None
                }
            })
        })
        .collect::<Vec<_>>();
    for (instruction_index, instruction) in decoded.iter().enumerate() {
        let offset = instruction.offset;
        if branch_of(instruction.instruction).is_some() {
            control_started = true;
        }
        let inside_backward_loop = backward_ranges
            .iter()
            .any(|(target, latch)| (*target..*latch).contains(&instruction_index));
        let controlled_vector_write = control_started || inside_backward_loop;
        let require_vector =
            |register: u8, initialized: &[bool; 256], pending: &[bool; 256]| -> CompileResult<()> {
                let index = usize::from(register);
                if pending[index] || !initialized[index] {
                    return Err(vector_error(offset));
                }
                Ok(())
            };
        let require_vector_source = |source: VectorSource,
                                     vector_initialized: &[bool; 256],
                                     pending_vector: &[bool; 256],
                                     scalar_initialized: &[bool; 128],
                                     pending_scalar: &[bool; 128]|
         -> CompileResult<()> {
            match source {
                VectorSource::Register(register) => {
                    require_vector(register, vector_initialized, pending_vector)
                }
                VectorSource::Scalar(register) => {
                    let index = usize::from(register);
                    if pending_scalar[index] || !scalar_initialized[index] {
                        return Err(scalar_error(offset));
                    }
                    Ok(())
                }
                VectorSource::Immediate(_) => Ok(()),
                VectorSource::Dpp(_) => Err(verify(
                    offset,
                    "DPP-modified sources are outside the structured-loop subset",
                )),
            }
        };
        let require_scalar_source = |source: ScalarSource,
                                     scalar_initialized: &[bool; 128],
                                     pending_scalar: &[bool; 128]|
         -> CompileResult<()> {
            match source {
                ScalarSource::Register(register) => {
                    let index = usize::from(register);
                    if pending_scalar[index] || !scalar_initialized[index] {
                        return Err(scalar_error(offset));
                    }
                    Ok(())
                }
                ScalarSource::Immediate(_) => Ok(()),
            }
        };
        let write_vector = |dst: u8,
                            vector_initialized: &mut [bool; 256],
                            control_started: bool|
         -> CompileResult<()> {
            let index = usize::from(dst);
            if control_started && !vector_initialized[index] {
                return Err(vector_write_error(offset));
            }
            vector_initialized[index] = true;
            Ok(())
        };

        match instruction.instruction {
            Instruction::BufferLoad { data, .. } => {
                if controlled_vector_write && !vector_initialized[usize::from(data)] {
                    return Err(vector_write_error(offset));
                }
                pending_vector[usize::from(data)] = true;
            }
            Instruction::WaitLoad => {
                for index in 0..256 {
                    if pending_vector[index] {
                        vector_initialized[index] = true;
                        pending_vector[index] = false;
                    }
                }
            }
            Instruction::BufferStore { data, .. } => {
                require_vector(data, &vector_initialized, &pending_vector)?;
            }
            Instruction::ScalarBufferLoad { dst, dwords, .. } => {
                for component in 0..dwords {
                    let Some(register) = dst.checked_add(component) else {
                        return Err(verify(
                            offset,
                            "scalar load destination exceeds the fixture register file",
                        ));
                    };
                    pending_scalar[usize::from(register)] = true;
                }
            }
            Instruction::WaitScalarLoad => {
                for index in 0..128 {
                    if pending_scalar[index] {
                        scalar_initialized[index] = true;
                        pending_scalar[index] = false;
                    }
                }
            }
            Instruction::MoveB32 { dst, src } => {
                require_vector_source(
                    src,
                    &vector_initialized,
                    &pending_vector,
                    &scalar_initialized,
                    &pending_scalar,
                )?;
                write_vector(dst, &mut vector_initialized, controlled_vector_write)?;
            }
            Instruction::VectorAlu {
                dst, src0, src1, ..
            } => {
                require_vector_source(
                    src0,
                    &vector_initialized,
                    &pending_vector,
                    &scalar_initialized,
                    &pending_scalar,
                )?;
                require_vector(src1, &vector_initialized, &pending_vector)?;
                write_vector(dst, &mut vector_initialized, controlled_vector_write)?;
            }
            Instruction::VectorAluVop3 {
                dst, src0, src1, ..
            } => {
                require_vector(src0, &vector_initialized, &pending_vector)?;
                require_vector(src1, &vector_initialized, &pending_vector)?;
                write_vector(dst, &mut vector_initialized, controlled_vector_write)?;
            }
            Instruction::VectorCompare { src0, src1, .. } => {
                require_vector_source(
                    src0,
                    &vector_initialized,
                    &pending_vector,
                    &scalar_initialized,
                    &pending_scalar,
                )?;
                require_vector(src1, &vector_initialized, &pending_vector)?;
            }
            Instruction::ScalarUnary { op, dst, src } => {
                require_scalar_source(src, &scalar_initialized, &pending_scalar)?;
                if matches!(
                    op,
                    ScalarUnaryOp::MovB32
                        | ScalarUnaryOp::AndSaveExecB32
                        | ScalarUnaryOp::OrSaveExecB32
                        | ScalarUnaryOp::XorSaveExecB32
                        | ScalarUnaryOp::Andn1SaveExecB32
                ) {
                    scalar_initialized[usize::from(dst)] = true;
                }
            }
            Instruction::ScalarAlu {
                dst, src0, src1, ..
            } => {
                require_scalar_source(src0, &scalar_initialized, &pending_scalar)?;
                require_scalar_source(src1, &scalar_initialized, &pending_scalar)?;
                scalar_initialized[usize::from(dst)] = true;
            }
            Instruction::ScalarImmediate { op, dst, .. } => {
                if op != ScalarImmediateOp::MovkI32 {
                    let index = usize::from(dst);
                    if pending_scalar[index] || !scalar_initialized[index] {
                        return Err(scalar_error(offset));
                    }
                }
                scalar_initialized[usize::from(dst)] = true;
            }
            Instruction::ScalarImmediateCompare { src, .. } => {
                let index = usize::from(src);
                if pending_scalar[index] || !scalar_initialized[index] {
                    return Err(scalar_error(offset));
                }
            }
            Instruction::ScalarCompare { src0, src1, .. } => {
                require_scalar_source(src0, &scalar_initialized, &pending_scalar)?;
                require_scalar_source(src1, &scalar_initialized, &pending_scalar)?;
            }
            _ => {}
        }
    }
    if pending_vector.iter().any(|pending| *pending) {
        return Err(verify(0, "outstanding vector load at program end"));
    }
    if pending_scalar.iter().any(|pending| *pending) {
        return Err(verify(0, "outstanding scalar load at program end"));
    }
    Ok(())
}

/// Compile a program in the structured runtime-loop subset.
///
/// This entry point is deliberately narrow. The caller uses it only after the
/// normal single-assignment lifter has rejected the program, so compile-time
/// bounded loops keep their existing unrolled representation and optimizer.
pub fn compile_runtime_loop(decoded: &[DecodedInstruction]) -> CompileResult<CompiledShader> {
    verify_runtime_loop_initialization(decoded)?;
    if !decoded.iter().any(|instruction| {
        branch_of(instruction.instruction).is_some_and(|branch| branch.target <= instruction.offset)
    }) {
        return Err(verify(0, "program does not contain a backward branch"));
    }
    Emitter::new(decoded)?.emit()
}
