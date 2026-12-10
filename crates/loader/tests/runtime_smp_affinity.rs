// SPDX-License-Identifier: GPL-3.0-or-later

//! Runtime coverage for process/thread affinity, ideal-processor metadata and
//! current-processor queries in the simulated group-zero topology.

mod support;

use std::sync::Arc;
use support::*;
use xenora_loader::services::sysinfo::GuestSystemProfile;
use xenora_loader::services::{MockClock, ServicesState};

const KERNEL32: &str = "kernel32.dll";
const SYSINFO: &str = "api-ms-win-core-sysinfo-l1-1-0.dll";
const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "GetLastError"),
    (KERNEL32, "GetProcessAffinityMask"),
    (KERNEL32, "SetProcessAffinityMask"),
    (KERNEL32, "SetThreadAffinityMask"),
    (KERNEL32, "GetThreadGroupAffinity"),
    (KERNEL32, "SetThreadGroupAffinity"),
    (KERNEL32, "SetThreadIdealProcessor"),
    (KERNEL32, "GetCurrentProcessorNumber"),
    (KERNEL32, "GetCurrentProcessorNumberEx"),
    (SYSINFO, "GetActiveProcessorCount"),
];
const CURRENT_PROCESS: u64 = u64::MAX;
const CURRENT_THREAD: u64 = u64::MAX - 1;
const INVALID_PARAMETER: u64 = 87;

fn four_processor_guest() -> Guest {
    let mut state = ServicesState::new(Arc::new(MockClock::new(0)));
    state.guest_profile = GuestSystemProfile { processors: 4 };
    Guest::with_state(IMPORTS, &[], state)
}

#[test]
fn affinity_metadata_and_processor_queries_follow_parallel_topology() {
    let mut guest = four_processor_guest();
    let (process_mask, system_mask) = (SCRATCH, SCRATCH + 8);
    assert_eq!(guest.call("GetActiveProcessorCount", &[0]), 4);
    assert_eq!(guest.call("GetActiveProcessorCount", &[0xffff]), 4);
    assert_eq!(guest.call("GetActiveProcessorCount", &[1]), 0);
    assert_eq!(
        guest.call(
            "GetProcessAffinityMask",
            &[CURRENT_PROCESS, process_mask, system_mask],
        ),
        1
    );
    assert_eq!(guest.u64_at(process_mask), 0b1111);
    assert_eq!(guest.u64_at(system_mask), 0b1111);

    assert_eq!(
        guest.call("SetProcessAffinityMask", &[CURRENT_PROCESS, 0]),
        0
    );
    assert_eq!(guest.error(), INVALID_PARAMETER);
    assert_eq!(
        guest.call("SetProcessAffinityMask", &[CURRENT_PROCESS, 0b1_0000]),
        0
    );
    assert_eq!(guest.error(), INVALID_PARAMETER);
    assert_eq!(
        guest.call("SetProcessAffinityMask", &[CURRENT_PROCESS, 0b0011]),
        1
    );
    assert_eq!(
        guest.call(
            "GetProcessAffinityMask",
            &[CURRENT_PROCESS, process_mask, system_mask],
        ),
        1
    );
    assert_eq!(guest.u64_at(process_mask), 0b0011);
    assert_eq!(guest.u64_at(system_mask), 0b1111);
    assert_eq!(
        guest.call("SetProcessAffinityMask", &[CURRENT_PROCESS, 0b1111]),
        1
    );

    // Scalar execution has one logical current processor even when the static
    // profile describes several processors; parallel leases overwrite it with
    // the claiming worker index.
    assert_eq!(guest.call("GetCurrentProcessorNumber", &[]), 0);
    let processor = SCRATCH + 0x20;
    guest.memory.write_bytes(processor, &[0xaa; 4]).unwrap();
    assert_eq!(guest.call("GetCurrentProcessorNumberEx", &[processor]), 0);
    assert_eq!(guest.u16_at(processor), 0);
    assert_eq!(guest.memory.read_u8(processor + 2).unwrap(), 0);
    assert_eq!(guest.memory.read_u8(processor + 3).unwrap(), 0);
}

#[test]
fn thread_affinity_and_ideal_processor_validate_the_attached_thread() {
    let mut guest = four_processor_guest();
    let report = guest.scheduled(
        "SetThreadAffinityMask",
        &[CURRENT_THREAD, 0b0101],
        64,
        2_000,
    );
    assert_eq!(report.main.get(xenora_loader::cpu::Register::Rax), 0b1111);

    let report = guest.scheduled("SetThreadAffinityMask", &[CURRENT_THREAD, 0], 64, 2_000);
    assert_eq!(report.main.get(xenora_loader::cpu::Register::Rax), 0);

    let report = guest.scheduled("SetThreadIdealProcessor", &[CURRENT_THREAD, 2], 64, 2_000);
    assert_eq!(report.main.get(xenora_loader::cpu::Register::Rax), 0);
    let report = guest.scheduled("SetThreadIdealProcessor", &[CURRENT_THREAD, 4], 64, 2_000);
    assert_eq!(
        report.main.get(xenora_loader::cpu::Register::Rax),
        u64::from(u32::MAX)
    );
}
