// SPDX-License-Identifier: GPL-3.0-or-later

//! Independent, compiled PE32+ witness for a small initial worker-stack
//! commitment growing within its reservation. The fixture observes the public
//! CreateThread and VirtualQuery contracts through the production registry.
//! Microsoft documents the stack sizing and one-shot guard behavior at:
//! https://learn.microsoft.com/en-us/windows/win32/procthread/thread-stack-size
//! https://learn.microsoft.com/en-us/windows/win32/memory/creating-guard-pages
//! https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-virtualquery
//! No native Windows or Xbox execution is implied.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_scheduled_parallel,
    run_synthetic_startup_scheduled_with_linking,
};
use xenora_loader::{
    ExitReason, ImportRegistry, MockClock, ServicesState, register_standard_services,
};

const IMAGE_BASE: u64 = 0x2_5000_0000;
const BUDGET: usize = 2_000_000;
const PAGE_READWRITE: u64 = 0x04;
const PAGE_GUARD: u64 = 0x100;
const MEM_COMMIT: u64 = 0x1000;
const MEM_RESERVE: u64 = 0x2000;
const MEM_PRIVATE: u64 = 0x20000;
const MBI_SIZE: u64 = 48;
const WORDS: usize = 111;

fn build() -> &'static Path {
    static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
    DIRECTORY.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let output = root.join(format!(
            "artifacts/stack-guard-growth-{}",
            std::process::id()
        ));
        let script = root.join("fixtures/pe/stack-guard-growth/build.sh");
        let result = Command::new("sh")
            .arg(&script)
            .arg(&output)
            .output()
            .expect("build the original C++ stack fixture");
        assert!(
            result.status.success(),
            "{} failed:\n{}\n{}",
            script.display(),
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        output
    })
}

#[derive(Clone, Copy, Debug)]
struct Query {
    address: u64,
    returned: u64,
    base: u64,
    allocation: u64,
    size: u64,
    state: u64,
    protection: u64,
    kind: u64,
}

impl Query {
    fn from_gate(words: &[u64; WORDS], offset: usize) -> Self {
        Self {
            address: words[offset],
            returned: words[offset + 1],
            base: words[offset + 2],
            allocation: words[offset + 3],
            size: words[offset + 4],
            state: words[offset + 5],
            protection: words[offset + 6],
            kind: words[offset + 7],
        }
    }

    fn end(self) -> Option<u64> {
        self.base.checked_add(self.size)
    }

    fn contains(self, address: u64) -> bool {
        self.returned == MBI_SIZE
            && self.base <= address
            && self.end().is_some_and(|end| address < end)
    }

    fn private_state(self, state: u64, allocation: u64) -> bool {
        self.contains(self.address)
            && self.allocation == allocation
            && self.state == state
            && self.kind == MEM_PRIVATE
    }

    fn writable(self, allocation: u64) -> bool {
        self.private_state(MEM_COMMIT, allocation) && self.protection == PAGE_READWRITE
    }

    fn guard_below(self, current: Self) -> bool {
        self.private_state(MEM_COMMIT, current.allocation)
            && self.protection == PAGE_READWRITE | PAGE_GUARD
            && self.end() == Some(current.base)
    }

    fn reserve_below(self, guard: Self, allocation: u64) -> bool {
        self.private_state(MEM_RESERVE, allocation) && self.end() == Some(guard.base)
    }
}

#[derive(Debug)]
struct Observation {
    initial_marker: u64,
    deepest_marker: u64,
    depth: u64,
    checksum: u64,
    worker_exit: u64,
    wait: u64,
    exit_query: u64,
    close: u64,
    worker_id: u64,
    initial: Query,
    initial_guard: Query,
    deepest: Query,
    deepest_guard: Query,
    old_guard: Query,
    initial_reserve: Query,
    deepest_reserve: Query,
    unwound: Query,
    unwound_guard: Query,
    unwound_reserve: Query,
    overflow_worker_exit: u64,
    overflow_wait: u64,
    overflow_exit_query: u64,
    overflow_close: u64,
    guarantee_call: u64,
    guarantee_previous: u64,
    overflow_hits: u64,
    overflow_code: u64,
    overflow_fault_rip_offset: u64,
    overflow_fault_page: u64,
    overflow_reset: u64,
    overflow_recovery: u64,
    overflow_guard: Query,
    overflow_remove: u64,
    overflow_unexpected: u64,
}

impl Observation {
    fn from_gate(words: &[u64; WORDS]) -> Self {
        Self {
            initial_marker: words[0],
            deepest_marker: words[1],
            depth: words[2],
            checksum: words[3],
            worker_exit: words[4],
            wait: words[5],
            exit_query: words[6],
            close: words[7],
            worker_id: words[8],
            initial: Query::from_gate(words, 9),
            initial_guard: Query::from_gate(words, 17),
            deepest: Query::from_gate(words, 25),
            deepest_guard: Query::from_gate(words, 33),
            old_guard: Query::from_gate(words, 41),
            initial_reserve: Query::from_gate(words, 49),
            deepest_reserve: Query::from_gate(words, 57),
            unwound: Query::from_gate(words, 65),
            unwound_guard: Query::from_gate(words, 73),
            unwound_reserve: Query::from_gate(words, 81),
            overflow_worker_exit: words[89],
            overflow_wait: words[90],
            overflow_exit_query: words[91],
            overflow_close: words[92],
            guarantee_call: words[93],
            guarantee_previous: words[94],
            overflow_hits: words[95],
            overflow_code: words[96],
            overflow_fault_rip_offset: words[97],
            overflow_fault_page: words[98],
            overflow_reset: words[99],
            overflow_recovery: words[100],
            overflow_guard: Query::from_gate(words, 101),
            overflow_remove: words[109],
            overflow_unexpected: words[110],
        }
    }
}

fn run(optimization: &str, quantum: usize, linking: bool) -> Observation {
    run_mode(optimization, quantum, 0, linking)
}

fn run_parallel(optimization: &str, quantum: usize, workers: usize) -> Observation {
    run_mode(optimization, quantum, workers, true)
}

fn run_mode(optimization: &str, quantum: usize, workers: usize, linking: bool) -> Observation {
    let name = format!("stack-guard-growth-{optimization}.exe");
    let bytes = std::fs::read(build().join(&name)).expect("read the authored PE32+");
    // PE32+ optional-header fields SizeOfStackReserve/SizeOfStackCommit.
    let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    let optional = pe + 24;
    assert_eq!(
        u16::from_le_bytes(bytes[optional..optional + 2].try_into().unwrap()),
        0x20b
    );
    let stack_size = |offset: usize| {
        u64::from_le_bytes(
            bytes[optional + offset..optional + offset + 8]
                .try_into()
                .unwrap(),
        )
    };
    assert_eq!(stack_size(72), 262_144);
    assert_eq!(stack_size(80), 4096);
    let inspected = probe_pe_bytes(&bytes, &ProbeConfig::default()).expect("inspect the guest PE");
    assert_eq!(inspected.import_error, None);
    for symbol in [
        "AddVectoredExceptionHandler",
        "RemoveVectoredExceptionHandler",
        "SetThreadStackGuarantee",
        "VirtualAlloc",
        "CreateThread",
        "VirtualQuery",
        "WaitForSingleObject",
        "GetExitCodeThread",
        "CloseHandle",
        "ExitProcess",
    ] {
        assert!(
            inspected.imports.iter().any(|entry| {
                entry.dll.eq_ignore_ascii_case("kernel32.dll") && entry.symbol == symbol
            }),
            "{name} must import kernel32.dll!{symbol}"
        );
    }
    assert!(
        inspected.imports.iter().any(|entry| {
            entry.dll.eq_ignore_ascii_case("ucrtbase.dll") && entry.symbol == "_resetstkoflw"
        }),
        "{name} must import ucrtbase.dll!_resetstkoflw"
    );
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: IMAGE_BASE,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let run = if workers == 0 {
        run_synthetic_startup_scheduled_with_linking(
            &bytes,
            layout,
            imports,
            Arc::clone(&state),
            BUDGET,
            quantum,
            linking,
            |_| {},
        )
    } else {
        run_synthetic_startup_scheduled_parallel(
            &bytes,
            layout,
            imports,
            Arc::clone(&state),
            BUDGET,
            quantum,
            workers,
            |_| {},
        )
    }
    .unwrap_or_else(|error| panic!("{name}, quantum {quantum}: {error}"));
    let section = run
        .image
        .pe
        .sections
        .iter()
        .find(|section| section.name == ".gate")
        .expect("the result section of the guest PE");
    assert!(section.virtual_size >= (WORDS * 8) as u32);
    let base = IMAGE_BASE + u64::from(section.virtual_address);
    let mut words = [0; WORDS];
    for (index, word) in words.iter_mut().enumerate() {
        *word = run
            .image
            .memory
            .read_u64(base + index as u64 * 8)
            .expect("the complete guest observation record");
    }
    let observed = Observation::from_gate(&words);
    assert_eq!(
        run.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "{name}, quantum {quantum}: {observed:?}"
    );
    assert_eq!(state.exit_status(), Some(0));
    assert_eq!(state.open_handle_count(), 0);
    if workers == 0 {
        assert!(run.dbt_metrics.native_bytes_emitted > 0);
    }
    assert!(run.execution.instructions_executed < BUDGET);
    observed
}

fn assert_overflow_recovery(observed: &Observation, label: &str) {
    const STATUS_STACK_OVERFLOW: u64 = 0xC000_00FD;
    assert_eq!(observed.overflow_worker_exit, 0, "{label} overflow worker");
    assert_eq!(observed.overflow_wait, 0, "{label} overflow wait");
    assert_ne!(
        observed.overflow_exit_query, 0,
        "{label} overflow exit query"
    );
    assert_ne!(observed.overflow_close, 0, "{label} overflow close");
    assert_eq!(
        observed.guarantee_call, 1,
        "{label} SetThreadStackGuarantee"
    );
    assert_eq!(
        observed.guarantee_previous, 0,
        "{label} initial stack guarantee"
    );
    assert_eq!(observed.overflow_hits, 1, "{label} overflow hit count");
    assert_eq!(
        observed.overflow_code, STATUS_STACK_OVERFLOW,
        "{label} overflow code"
    );
    assert_eq!(
        observed.overflow_fault_rip_offset, 10,
        "{label} exact overflow store offset"
    );
    assert_eq!(
        observed.overflow_fault_page, observed.overflow_guard.address,
        "{label} overflow guard address"
    );
    assert_eq!(observed.overflow_reset, 1, "{label} _resetstkoflw result");
    assert_eq!(
        observed.overflow_recovery, 1,
        "{label} overflow recovery epilogue"
    );
    assert_eq!(
        observed.overflow_guard.protection,
        PAGE_READWRITE | PAGE_GUARD,
        "{label} reset guard protection"
    );
    assert_eq!(
        observed.overflow_fault_page - observed.overflow_guard.allocation,
        3 * 4096,
        "{label} two guaranteed pages remain below the overflow guard"
    );
    assert_eq!(
        observed.overflow_remove, 1,
        "{label} vectored overflow handler removed"
    );
    assert_eq!(
        observed.overflow_unexpected, 0,
        "{label} unexpected overflow-dispatch exception"
    );
}

fn cases() -> impl Iterator<Item = (&'static str, usize, bool)> {
    ["O0", "O1", "O2"].into_iter().flat_map(|optimization| {
        [1, 64].into_iter().flat_map(move |quantum| {
            [false, true]
                .into_iter()
                .map(move |linking| (optimization, quantum, linking))
        })
    })
}

#[test]
fn compiled_recursion_really_descends_and_preserves_live_frames() {
    for (optimization, quantum, linking) in cases() {
        let observed = run(optimization, quantum, linking);
        let label = format!("{optimization}, quantum {quantum}, linking {linking}");
        eprintln!("{label}: {observed:?}");
        assert_eq!(observed.depth, 200, "{label}");
        // The authored function contributes d + (3*d + 7) for each d=1..200.
        // Expected sum: 4 * (200 * 201 / 2) + 7 * 200 = 81,800.
        assert_eq!(observed.checksum, 81_800, "{label}");
        assert_eq!(observed.worker_exit, 0, "{label}");
        assert_eq!(observed.wait, 0, "WAIT_OBJECT_0, {label}");
        assert_ne!(observed.exit_query, 0, "{label}");
        assert_ne!(observed.close, 0, "{label}");
        assert_ne!(observed.worker_id, 0, "{label}");
        assert!(
            observed.initial_marker > observed.deepest_marker
                && observed.initial_marker - observed.deepest_marker >= 100_000
                && observed.initial_marker - observed.deepest_marker < 262_144,
            "{label} did not touch deeply separated stack frames"
        );
        assert!(observed.initial.writable(observed.initial.allocation));
        assert!(observed.initial.contains(observed.initial_marker));
        assert!(observed.deepest.writable(observed.deepest.allocation));
        assert!(observed.deepest.contains(observed.deepest_marker));
        assert_overflow_recovery(&observed, &label);
    }
}

#[test]
fn small_commit_growth_survives_two_parallel_workers() {
    let observed = run_parallel("O2", 64, 2);
    assert_eq!(observed.depth, 200);
    assert_eq!(observed.checksum, 81_800);
    assert!(observed.deepest_guard.guard_below(observed.deepest));
    assert!(observed.old_guard.writable(observed.initial.allocation));
    assert!(observed.unwound.base <= observed.deepest.base);
    assert_overflow_recovery(&observed, "parallel overflow recovery");
}

#[test]
fn small_commit_grows_and_moves_the_one_shot_stack_guard() {
    let mut failures = Vec::new();
    for (optimization, quantum, linking) in cases() {
        let o = run(optimization, quantum, linking);
        let label = format!("{optimization}, quantum {quantum}, linking {linking}");
        eprintln!("{label}: {o:?}");
        let allocation = o.initial.allocation;
        let checks = [
            (
                "all three snapshots describe the same private writable stack and high boundary",
                o.initial.writable(allocation)
                    && o.deepest.writable(allocation)
                    && o.unwound.writable(allocation)
                    && o.initial.end() == allocation.checked_add(262_144)
                    && o.initial.end() == o.deepest.end()
                    && o.deepest.end() == o.unwound.end(),
            ),
            (
                "initial guard is committed and immediately below the writable stack",
                o.initial_guard.guard_below(o.initial),
            ),
            (
                "initial lower stack address range remains reserved",
                o.initial_reserve.reserve_below(o.initial_guard, allocation),
            ),
            (
                "actual descent crosses the original guard address into a newly committed range",
                o.initial.contains(o.initial_marker)
                    && o.deepest.contains(o.deepest_marker)
                    && o.deepest_marker < o.initial_guard.base
                    && o.deepest.base < o.initial.base,
            ),
            (
                "the original guard address is now committed writable, without PAGE_GUARD",
                o.old_guard.address == o.initial_guard.address && o.old_guard.writable(allocation),
            ),
            (
                "the new guard is committed below the expanded stack and lower than the old guard",
                o.deepest_guard.guard_below(o.deepest)
                    && o.deepest_guard.base < o.initial_guard.base,
            ),
            (
                "uncommitted reserve still exists below the new guard",
                o.deepest_reserve.reserve_below(o.deepest_guard, allocation)
                    && o.initial_reserve.base == o.deepest_reserve.base
                    && o.deepest_reserve.size < o.initial_reserve.size,
            ),
            (
                "committed growth and the new guard persist after the recursive frames unwind",
                o.unwound.base <= o.deepest.base
                    && o.unwound.contains(o.initial_marker)
                    && o.unwound_guard.guard_below(o.unwound)
                    && o.unwound_guard.base <= o.deepest_guard.base
                    && o.unwound_reserve.reserve_below(o.unwound_guard, allocation)
                    && o.unwound_reserve.base == o.deepest_reserve.base
                    && o.unwound_reserve.size <= o.deepest_reserve.size,
            ),
        ];
        for (expectation, satisfied) in checks {
            if !satisfied {
                failures.push(format!("{label}: {expectation}"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "dynamic stack growth contract failed:\n{}",
        failures.join("\n")
    );
}
