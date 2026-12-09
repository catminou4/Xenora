// SPDX-License-Identifier: GPL-3.0-or-later

//! Compiled PE32+ witness for precise hardware-fault delivery through VEH/VCH.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled,
    run_synthetic_startup_scheduled_parallel, run_synthetic_startup_scheduled_with_linking,
};
use xenora_loader::{
    ExitReason, ImportRegistry, MockClock, ServicesState, register_standard_services,
};

const IMAGE_BASE: u64 = 0x2_5000_0000;
const BUDGET: usize = 2_000_000;
const WORDS: usize = 48;
const MAGIC: u64 = 0x4857_4641_554C_5453;
const PAGE_NOACCESS: u64 = 0x01;
const PAGE_READWRITE: u64 = 0x04;
const PAGE_WRITECOPY: u64 = 0x08;
const STATUS_ACCESS_VIOLATION: u64 = 0xC000_0005;

fn build() -> &'static Path {
    static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
    DIRECTORY.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let output = root.join(format!("artifacts/veh-hw-faults-{}", std::process::id()));
        let script = root.join("fixtures/pe/veh-hw-faults/build.sh");
        let result = Command::new("sh")
            .arg(&script)
            .arg(&output)
            .output()
            .expect("build the hardware-fault fixture");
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

#[derive(Debug)]
struct Observation {
    words: [u64; WORDS],
}

impl Observation {
    fn get(&self, index: usize) -> u64 {
        self.words[index]
    }
}

fn observe(
    optimization: &str,
    quantum: usize,
    interpreted: bool,
    linking: bool,
    workers: usize,
) -> Observation {
    let name = format!("veh-hw-faults-{optimization}.exe");
    let bytes = std::fs::read(build().join(&name)).expect("read the authored PE32+");
    let inspected = probe_pe_bytes(&bytes, &ProbeConfig::default()).expect("inspect the guest PE");
    assert_eq!(inspected.import_error, None);
    for symbol in [
        "AddVectoredExceptionHandler",
        "RemoveVectoredExceptionHandler",
        "AddVectoredContinueHandler",
        "RemoveVectoredContinueHandler",
        "VirtualAlloc",
        "VirtualProtect",
        "VirtualQuery",
        "ExitProcess",
    ] {
        assert!(
            inspected.imports.iter().any(|entry| {
                entry.dll.eq_ignore_ascii_case("kernel32.dll") && entry.symbol == symbol
            }),
            "{name} must import kernel32.dll!{symbol}"
        );
    }
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    let mut imports = ImportRegistry::new();
    register_standard_services(&mut imports, Arc::clone(&state));
    let layout = StartupLayout {
        image_base: IMAGE_BASE,
        stack_top: 0x2_0001_0000,
        tls_base: 0x3_0000_0000,
    };
    let run = if workers != 0 {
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
    } else if interpreted {
        run_synthetic_startup_interpreted_scheduled(
            &bytes,
            layout,
            imports,
            Arc::clone(&state),
            BUDGET,
            quantum,
            |_| {},
        )
    } else {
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
    }
    .unwrap_or_else(|error| panic!("{name}, quantum {quantum}: {error}"));
    assert_eq!(run.execution.exit_reason, ExitReason::ProcessExit(0));
    assert_eq!(state.exit_status(), Some(0));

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
    Observation { words }
}

fn assert_expected(observed: &Observation, label: &str) {
    eprintln!("{label}: {observed:?}");
    let w = |index| observed.get(index);
    assert_eq!(w(0), MAGIC, "{label} magic");
    assert_eq!(w(1), 0x1212_1212_1212, "{label} VEH order");
    assert_eq!(w(2), 1, "{label} precise hits");
    assert_eq!(w(3), STATUS_ACCESS_VIOLATION, "{label} precise code");
    assert_eq!(w(4), 1, "{label} precise write kind");
    assert_ne!(w(5), 0, "{label} precise fault address");
    assert_eq!(w(5), w(11), "{label} RCX names the faulting address");
    assert_eq!(w(6), w(7), "{label} exception and context RIP agree");
    assert_eq!(
        w(8),
        33,
        "{label} exact mid-block faulting instruction offset"
    );
    assert_eq!(w(9), 0x1122, "{label} precise RBX");
    assert_eq!(w(10), 0x3344, "{label} precise R12");
    assert_eq!(w(12), PAGE_NOACCESS, "{label} protection before repair");
    assert_eq!(w(13), 0x5b, "{label} repaired write retried");
    assert_eq!(w(14), 1, "{label} divide hits");
    assert_eq!(w(15), 0x1234, "{label} divide result");
    assert_eq!(w(16), 2, "{label} both VCHs observed continuation");
    assert_eq!(w(17), 0x1234, "{label} VCH observed mutated RAX");
    assert_eq!(w(18), 2, "{label} VCH observed mutated division RIP");
    assert_eq!(w(19), 1, "{label} breakpoint hits");
    assert_eq!(w(20), 1, "{label} breakpoint RIP advancement");
    assert_eq!(w(21), 1, "{label} breakpoint continuation");
    assert_eq!(w(22), 1, "{label} one-shot guard hit count");
    assert_eq!(w(23), 1, "{label} guard write kind");
    assert_ne!(w(24), 0, "{label} guard fault address");
    assert_eq!(w(25), PAGE_READWRITE, "{label} guard consumed");
    assert_eq!(w(26), 0x42, "{label} second guard write");
    assert_eq!(w(27), 4, "{label} write-copy caused no extra vectored hit");
    assert_eq!(w(28), PAGE_WRITECOPY, "{label} write-copy before write");
    assert_eq!(
        w(29),
        PAGE_READWRITE,
        "{label} written write-copy page converted"
    );
    assert_eq!(
        w(30),
        PAGE_WRITECOPY,
        "{label} untouched write-copy page unchanged"
    );
    assert_eq!(w(31), 0x63, "{label} private copy value");
    assert_eq!(w(32), 0x2121_2121_2121, "{label} VCH order");
    assert_eq!(w(33), 0x0f, "{label} handlers removed");
    assert_eq!(w(34), 0, "{label} unexpected exception");
    assert_eq!(w(35), 2, "{label} two single-step hits");
    assert_eq!(
        w(36),
        23,
        "{label} first trap after the instruction following POPFQ"
    );
    assert_eq!(
        w(37) & 0x100,
        0,
        "{label} TF clear in first handler context"
    );
    assert_eq!(w(38), 0x1122, "{label} first trap victim RBX committed");
    assert_eq!(w(39), 33, "{label} second trap after restored TF victim");
    assert_eq!(
        w(40) & 0x100,
        0,
        "{label} TF clear in second handler context"
    );
    assert_eq!(w(41), 0x3344, "{label} second trap victim R12 committed");
    assert_eq!(w(42), 1, "{label} single-stepped code returned");
}

#[test]
fn hardware_fault_witness_runs_in_the_interpreter() {
    for optimization in ["O1", "O2"] {
        let observed = observe(optimization, 64, true, true, 0);
        assert_expected(&observed, &format!("{optimization}, interpreter"));
    }
}

#[test]
fn hardware_fault_witness_runs_in_dbt_quanta_and_linking_modes() {
    for optimization in ["O1", "O2"] {
        for quantum in [1, 64] {
            for linking in [false, true] {
                let observed = observe(optimization, quantum, false, linking, 0);
                assert_expected(
                    &observed,
                    &format!("{optimization}, quantum {quantum}, linking {linking}"),
                );
            }
        }
    }
}

#[test]
fn hardware_fault_witness_runs_with_two_parallel_workers() {
    for optimization in ["O1", "O2"] {
        let observed = observe(optimization, 64, false, true, 2);
        assert_expected(&observed, &format!("{optimization}, parallel workers 2"));
    }
}
