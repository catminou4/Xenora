// SPDX-License-Identifier: GPL-3.0-or-later

//! Release-mode replay of the `cpu_engines` fuzz harness without the
//! sanitizer-instrumented build: the input layout, run modes and outcome
//! comparison replicate `fuzz/fuzz_targets/cpu_engines.rs` exactly. Two
//! uses, both manual (`--ignored`, release recommended):
//!
//! - corpus replay: every file in `artifacts/fuzz/cpu_engines` (or
//!   `REPLAY_DIR`) is run through the same comparisons the fuzzer performs;
//! - deterministic random campaign: `REPLAY_COUNT=n` inputs from a splitmix
//!   stream seeded by `REPLAY_SEED` (default constant), with lengths and
//!   register/flag bytes driven by the stream.
//!
//! Neither replaces coverage-guided fuzzing; they exist because the
//! instrumented build needs more memory than this machine reliably has.

use xenora_loader::cpu::{CpuState, ExecutionResult, ExitReason, Interpreter, RFlags, Register};
use xenora_loader::dbt::DbtEngine;
use xenora_loader::memory::{GuestMemory, MemoryPermissions};

const CODE: u64 = 0x40_0000;
const DATA: u64 = 0x50_0000;
const PAGE: usize = 0x1000;
const HEADER: usize = 2 + 16;
const MAX_CODE: usize = 4096 - HEADER;
const STACK: u64 = DATA + PAGE as u64 - 0x100;
const EDGES: [u64; 16] = [
    0,
    1,
    2,
    7,
    0x1f,
    0x3f,
    0x40,
    0x7f,
    0x80,
    0xff,
    0x7fff_ffff,
    0x8000_0000,
    0xffff_ffff,
    0x7fff_ffff_ffff_ffff,
    0x8000_0000_0000_0000,
    u64::MAX,
];
const BUDGET: usize = 256;
const JIT_CAPACITY: usize = 1 << 20;

struct Input<'a> {
    flags: u8,
    split: usize,
    registers: &'a [u8],
    code: &'a [u8],
}

impl<'a> Input<'a> {
    fn parse(data: &'a [u8]) -> Option<Self> {
        if data.len() <= HEADER || data.len() - HEADER > MAX_CODE {
            return None;
        }
        let (header, code) = data.split_at(HEADER);
        Some(Self {
            flags: header[0],
            split: 1 + usize::from(header[1]) % (BUDGET - 1),
            registers: &header[2..],
            code,
        })
    }

    fn memory(&self) -> GuestMemory {
        let mut code = self.code.to_vec();
        code.push(0xf4);
        let permissions = if self.flags & 0x80 != 0 {
            MemoryPermissions::READ_WRITE_EXECUTE
        } else {
            MemoryPermissions::READ_EXECUTE
        };
        let mut memory = GuestMemory::new();
        memory
            .map_region_with_data(CODE, code.len(), permissions, &code)
            .unwrap();
        let data: Vec<u8> = (0..PAGE)
            .map(|i| (i as u8).wrapping_mul(37) ^ 0x5a)
            .collect();
        memory
            .map_region_with_data(DATA, PAGE, MemoryPermissions::READ_WRITE, &data)
            .unwrap();
        memory
    }

    fn cpu(&self) -> CpuState {
        let mut cpu = CpuState::new(CODE, STACK);
        for (register, &choice) in cpu.gpr.iter_mut().zip(self.registers) {
            *register = if choice & 0x80 == 0 {
                DATA + u64::from(choice) * 0x20
            } else {
                EDGES[usize::from(choice & 0x0f)]
            };
        }
        cpu.set(Register::Rsp, STACK);
        cpu.xmm = std::array::from_fn(|i| {
            0x0123_4567_89ab_cdef_fedc_ba98_7654_3210u128.rotate_left(i as u32 * 9)
        });
        let f = self.flags;
        cpu.flags = RFlags {
            cf: f & 1 != 0,
            pf: f & 2 != 0,
            af: f & 4 != 0,
            zf: f & 8 != 0,
            sf: f & 16 != 0,
            of: f & 32 != 0,
        };
        cpu.df = f & 64 != 0;
        cpu.fs_base = DATA;
        cpu.gs_base = DATA + 0x800;
        cpu
    }
}

struct Outcome {
    exit: ExitReason,
    retired: usize,
    cpu: CpuState,
    code: Vec<u8>,
    data: Vec<u8>,
}

impl Outcome {
    fn new(retired: usize, result: ExecutionResult, memory: &GuestMemory, code_len: usize) -> Self {
        let mut code = vec![0; code_len + 1];
        memory.read_bytes(CODE, &mut code).unwrap();
        let mut data = vec![0; PAGE];
        memory.read_bytes(DATA, &mut data).unwrap();
        Self {
            exit: result.exit_reason,
            retired,
            cpu: result.final_state,
            code,
            data,
        }
    }

    fn check(&self, engine: &str, reference: &Self, input: &Input) -> Result<(), String> {
        let context = || {
            format!(
                "{engine} vs interpreter, flags {:#04x}, split {}, code {:02x?}",
                input.flags, input.split, input.code
            )
        };
        if self.exit != reference.exit {
            return Err(format!("exit: {}", context()));
        }
        if self.retired != reference.retired {
            return Err(format!(
                "retired {} vs {}: {}",
                self.retired,
                reference.retired,
                context()
            ));
        }
        if self.cpu != reference.cpu {
            return Err(format!("state: {}", context()));
        }
        if self.data != reference.data {
            return Err(format!("data: {}", context()));
        }
        if self.code != reference.code {
            return Err(format!("code bytes: {}", context()));
        }
        Ok(())
    }
}

fn interpret(input: &Input, budgets: &[usize]) -> Outcome {
    let mut memory = input.memory();
    let mut cpu = input.cpu();
    let mut retired = 0;
    let mut last = None;
    for &budget in budgets {
        let result = Interpreter::new(cpu, &mut memory, budget).run();
        retired += result.instructions_executed;
        cpu = result.final_state.clone();
        let stop = result.exit_reason != ExitReason::StepLimitExceeded;
        last = Some(result);
        if stop {
            break;
        }
    }
    Outcome::new(retired, last.unwrap(), &memory, input.code.len())
}

fn translate(engine: &mut DbtEngine, input: &Input, budgets: &[usize]) -> Option<Outcome> {
    let mut memory = input.memory();
    let mut cpu = input.cpu();
    let mut retired = 0;
    let mut last = None;
    for &budget in budgets {
        let result = engine.run(&mut cpu, &mut memory, budget);
        if result.exit_reason == ExitReason::JitCacheExhausted {
            return None;
        }
        retired += result.instructions_executed;
        cpu = result.final_state.clone();
        let stop = result.exit_reason != ExitReason::StepLimitExceeded;
        last = Some(result);
        if stop {
            break;
        }
    }
    Some(Outcome::new(
        retired,
        last.unwrap(),
        &memory,
        input.code.len(),
    ))
}

/// One input through the exact fuzz-target comparison; error text on divergence.
fn run_one(data: &[u8]) -> Result<(), String> {
    let Some(input) = Input::parse(data) else {
        return Ok(());
    };
    let whole = [BUDGET];
    let split = [input.split, BUDGET - input.split];
    let reference = interpret(&input, &whole);
    interpret(&input, &split)
        .check("interpreter (split)", &reference, &input)
        .map_err(|e| format!("input {:02x?}: {e}", data))?;
    let reference = if let ExitReason::Syscall(_) = reference.exit {
        let mut before = interpret(&input, &[reference.retired - 1]);
        before.exit = ExitReason::IllegalInstruction(0x05);
        before
    } else {
        reference
    };
    let mut engine = DbtEngine::new(JIT_CAPACITY).unwrap();
    for engine_name in ["DBT (cold)", "DBT (warm)"] {
        if let Some(outcome) = translate(&mut engine, &input, &whole) {
            outcome
                .check(engine_name, &reference, &input)
                .map_err(|e| format!("input {:02x?}: {e}", data))?;
        }
    }
    let mut engine = DbtEngine::new(JIT_CAPACITY).unwrap();
    if let Some(outcome) = translate(&mut engine, &input, &split) {
        outcome
            .check("DBT (split)", &reference, &input)
            .map_err(|e| format!("input {:02x?}: {e}", data))?;
    }
    Ok(())
}

fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

#[test]
#[ignore = "manual release-mode differential campaign; needs artifacts corpus"]
fn corpus_replay_and_random_campaign() {
    let mut failures = Vec::new();
    let mut total = 0usize;
    let dir = std::env::var("REPLAY_DIR").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../artifacts/fuzz/cpu_engines"
        )
        .into()
    });
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            total += 1;
            if let Err(error) = run_one(&bytes) {
                failures.push(format!("{}: {error}", path.display()));
            }
        }
    }
    eprintln!("corpus replay: {total} inputs, {} failures", failures.len());

    let count = std::env::var("REPLAY_COUNT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0usize);
    let mut state = std::env::var("REPLAY_SEED")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0x5eed_u64);
    let mut random_failures = 0;
    for index in 0..count {
        let len = 1 + (splitmix64(&mut state) % 200) as usize;
        let bytes: Vec<u8> = (0..len).map(|_| splitmix64(&mut state) as u8).collect();
        if let Err(error) = run_one(&bytes) {
            random_failures += 1;
            failures.push(format!("random {index}: {error}"));
        }
    }
    eprintln!("random campaign: {count} inputs, {random_failures} failures");
    assert!(
        failures.is_empty(),
        "{} divergences:\n{}",
        failures.len(),
        failures[..failures.len().min(4)].join("\n")
    );
}
