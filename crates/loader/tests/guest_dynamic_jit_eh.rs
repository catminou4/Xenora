// SPDX-License-Identifier: GPL-3.0-or-later

//! Compiled PE32+ witness for dynamic x64 unwind tables. The guest registers
//! the same generated-code frame directly and through the documented callback
//! contract, raises through it, and reports observable lookup and unwind state.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, OnceLock};
use xenora_loader::probe::{ProbeConfig, probe_pe_bytes};
use xenora_loader::startup::{
    StartupLayout, run_synthetic_startup_interpreted_scheduled,
    run_synthetic_startup_scheduled_with_linking,
};
use xenora_loader::{
    ExitReason, ImportRegistry, MockClock, ServicesState, register_standard_services,
};

const IMAGE_BASE: u64 = 0x2_5000_0000;
const BUDGET: usize = 2_000_000;
const WORDS: usize = 24;
const MAGIC_R12: u64 = 0x1122_3344_5566_7788;
const CODE_LENGTH: u64 = 0x30;
const CALL_SITE_OFFSET: u64 = 0x29;
const TABLE_OFFSET: u64 = 0x900;

fn build() -> &'static Path {
    static DIRECTORY: OnceLock<PathBuf> = OnceLock::new();
    DIRECTORY.get_or_init(|| {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let output = root.join(format!("artifacts/dynamic-jit-eh-{}", std::process::id()));
        let script = root.join("fixtures/pe/dynamic-jit-eh/build.sh");
        let result = Command::new("sh")
            .arg(&script)
            .arg(&output)
            .output()
            .expect("build the dynamic unwind-table fixture");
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
    magic: u64,
    direct_lookup_entry: u64,
    direct_lookup_base: u64,
    direct_caught: u64,
    direct_r12: u64,
    direct_exception_address: u64,
    direct_context_rip: u64,
    deleted_direct: u64,
    installed_callback: u64,
    callback_lookup_entry: u64,
    callback_lookup_base: u64,
    callback_calls: u64,
    callback_context: u64,
    callback_lookup_pc: u64,
    callback_unwind_pc: u64,
    callback_caught: u64,
    callback_r12: u64,
    callback_exception_address: u64,
    callback_context_rip: u64,
    deleted_callback: u64,
    jit_base: u64,
    jit_end: u64,
    unexpected_return: u64,
    freed: u64,
}

impl Observation {
    fn from_gate(words: &[u64; WORDS]) -> Self {
        Self {
            magic: words[0],
            direct_lookup_entry: words[1],
            direct_lookup_base: words[2],
            direct_caught: words[3],
            direct_r12: words[4],
            direct_exception_address: words[5],
            direct_context_rip: words[6],
            deleted_direct: words[7],
            installed_callback: words[8],
            callback_lookup_entry: words[9],
            callback_lookup_base: words[10],
            callback_calls: words[11],
            callback_context: words[12],
            callback_lookup_pc: words[13],
            callback_unwind_pc: words[14],
            callback_caught: words[15],
            callback_r12: words[16],
            callback_exception_address: words[17],
            callback_context_rip: words[18],
            deleted_callback: words[19],
            jit_base: words[20],
            jit_end: words[21],
            unexpected_return: words[22],
            freed: words[23],
        }
    }
}

fn run(optimization: &str, quantum: usize, interpreted: bool, linking: bool) -> Observation {
    let name = format!("dynamic-jit-eh-{optimization}.exe");
    let bytes = std::fs::read(build().join(&name)).expect("read the authored PE32+");
    let inspected = probe_pe_bytes(&bytes, &ProbeConfig::default()).expect("inspect the guest PE");
    assert_eq!(inspected.import_error, None);
    for symbol in [
        "RaiseException",
        "RtlAddFunctionTable",
        "RtlDeleteFunctionTable",
        "RtlInstallFunctionTableCallback",
        "RtlLookupFunctionEntry",
        "VirtualAlloc",
        "VirtualFree",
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
    let run = if interpreted {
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
    let label = format!("{name}, quantum {quantum}, interpreted={interpreted}");
    assert_eq!(
        run.execution.exit_reason,
        ExitReason::ProcessExit(0),
        "{label}"
    );
    assert_eq!(state.exit_status(), Some(0));
    assert_eq!(state.open_handle_count(), 0);
    assert!(run.execution.instructions_executed < BUDGET);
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
    Observation::from_gate(&words)
}

fn check(o: &Observation, label: String) {
    assert_eq!(o.magic, MAGIC_R12, "{label}");
    assert_eq!(o.jit_end - o.jit_base, CODE_LENGTH, "{label}");
    assert_eq!(o.unexpected_return, 0, "{label}");
    let table = o.jit_base + TABLE_OFFSET;
    let pc = o.jit_base + CALL_SITE_OFFSET;

    assert_eq!(o.direct_lookup_entry, table, "{label}");
    assert_eq!(o.direct_lookup_base, o.jit_base, "{label}");
    assert_eq!(o.direct_caught, 1, "{label}");
    assert_eq!(o.direct_r12, MAGIC_R12, "{label}");
    assert_eq!(o.direct_exception_address, pc, "{label}");
    assert_eq!(o.direct_context_rip, pc, "{label}");
    assert_eq!(o.deleted_direct, 1, "{label}");

    assert_eq!(o.installed_callback, 1, "{label}");
    assert_eq!(o.callback_lookup_entry, table, "{label}");
    assert_eq!(o.callback_lookup_base, o.jit_base, "{label}");
    assert_eq!(o.callback_calls, 3, "{label}");
    assert_eq!(o.callback_context, table, "{label}");
    assert_eq!(o.callback_lookup_pc, pc, "{label}");
    assert_eq!(o.callback_unwind_pc, pc, "{label}");
    assert_eq!(o.callback_caught, 1, "{label}");
    assert_eq!(o.callback_r12, MAGIC_R12, "{label}");
    assert_eq!(o.callback_exception_address, pc, "{label}");
    assert_eq!(o.callback_context_rip, pc, "{label}");
    assert_eq!(o.deleted_callback, 1, "{label}");
    assert_eq!(o.freed, 1, "{label}");
}

#[test]
fn direct_and_callback_dynamic_tables_unwind_through_generated_code() {
    for optimization in ["O1", "O2"] {
        for quantum in [1, 64] {
            for linking in [false, true] {
                let label = format!("{optimization}, quantum {quantum}, linking {linking}");
                let observed = run(optimization, quantum, false, linking);
                check(&observed, format!("{label}, dbt"));
            }
        }
    }
}

#[test]
fn callback_dynamic_tables_unwind_in_the_interpreter() {
    for optimization in ["O1", "O2"] {
        let observed = run(optimization, 64, true, true);
        check(&observed, format!("{optimization}, interpreter"));
    }
}
