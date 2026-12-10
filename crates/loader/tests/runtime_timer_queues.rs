// SPDX-License-Identifier: GPL-3.0-or-later

//! Legacy timer-queue services through original byte-built PE32+ guests.
//!
//! The tests pin the distinct `WAITORTIMERCALLBACK` ABI, default and explicit
//! queues, one-shot/periodic re-arming, change-after-expiry semantics and
//! deletion completion events. Scheduling remains Xenora's documented
//! cooperative callback pump rather than a host worker pool.

mod support;

use support::*;
use xenora_loader::scheduler::Outcome;

const KERNEL32: &str = "kernel32.dll";

const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "GetLastError"),
    (KERNEL32, "CreateTimerQueue"),
    (KERNEL32, "CreateTimerQueueTimer"),
    (KERNEL32, "ChangeTimerQueueTimer"),
    (KERNEL32, "DeleteTimerQueue"),
    (KERNEL32, "DeleteTimerQueueEx"),
    (KERNEL32, "DeleteTimerQueueTimer"),
    (KERNEL32, "CreateEventA"),
    (KERNEL32, "WaitForSingleObject"),
    (KERNEL32, "CloseHandle"),
    (KERNEL32, "Sleep"),
];

const OUT_PARAM: u64 = SCRATCH + 0x100;
const OUT_FIRED: u64 = SCRATCH + 0x108;
const COUNT: u64 = SCRATCH + 0x110;
const TIMER_SLOT: u64 = SCRATCH + 0x118;
const CONTEXT: u64 = 0x5150_A5A5_2026_1107;

fn push_u32(asm: &mut Vec<u8>, value: u32) {
    asm.extend_from_slice(&value.to_le_bytes());
}

fn legacy_timer_callback() -> Vec<u8> {
    // WAITORTIMERCALLBACK(parameter, timer_or_wait_fired). Preserve both
    // arguments, count the invocation and return without touching the stack.
    let mut asm = Vec::new();
    asm.extend_from_slice(&[0x41, 0xBA]); // mov r10d, OUT_PARAM
    push_u32(&mut asm, OUT_PARAM as u32);
    asm.extend_from_slice(&[0x49, 0x89, 0x0A]); // mov [r10], rcx
    asm.extend_from_slice(&[0x41, 0xBA]); // mov r10d, OUT_FIRED
    push_u32(&mut asm, OUT_FIRED as u32);
    asm.extend_from_slice(&[0x49, 0x89, 0x12]); // mov [r10], rdx
    asm.extend_from_slice(&[0x41, 0xBA]); // mov r10d, COUNT
    push_u32(&mut asm, COUNT as u32);
    asm.extend_from_slice(&[0x41, 0xFF, 0x02]); // inc dword [r10]
    asm.push(0xC3); // ret
    asm
}

fn reset(guest: &mut Guest) {
    guest.memory.write_u64(OUT_PARAM, 0).unwrap();
    guest.memory.write_u64(OUT_FIRED, 0).unwrap();
    guest.memory.write_u32(COUNT, 0).unwrap();
    guest.memory.write_u64(TIMER_SLOT, 0).unwrap();
}

fn sleep_once(guest: &mut Guest, milliseconds: u64) {
    let report = guest.scheduled("Sleep", &[milliseconds], 1, 20_000);
    assert_eq!(report.outcome, Outcome::Halted);
}

#[test]
fn one_shot_timer_uses_the_legacy_callback_abi() {
    let mut guest = Guest::new(IMPORTS, &[legacy_timer_callback()]);
    reset(&mut guest);
    let queue = guest.call("CreateTimerQueue", &[]);
    assert_ne!(queue, 0);

    assert_eq!(
        guest.call(
            "CreateTimerQueueTimer",
            &[TIMER_SLOT, queue, routine(0), CONTEXT, 0, 0, 0],
        ),
        1
    );
    let timer = guest.u64_at(TIMER_SLOT);
    assert_ne!(timer, 0);
    assert_eq!(guest.u32_at(COUNT), 0);

    sleep_once(&mut guest, 1);
    assert_eq!(guest.u32_at(COUNT), 1);
    assert_eq!(guest.u64_at(OUT_PARAM), CONTEXT);
    assert_eq!(guest.u64_at(OUT_FIRED), 1);

    // A zero-period timer does not re-arm after its first callback.
    sleep_once(&mut guest, 5);
    assert_eq!(guest.u32_at(COUNT), 1);

    assert_eq!(guest.call("DeleteTimerQueueTimer", &[queue, timer, 0]), 1);
    assert_eq!(guest.call("DeleteTimerQueue", &[queue]), 1);
}

#[test]
fn periodic_timers_rearm_and_delete_cancels_pending_callbacks() {
    let mut guest = Guest::new(IMPORTS, &[legacy_timer_callback()]);
    reset(&mut guest);

    assert_eq!(
        guest.call(
            "CreateTimerQueueTimer",
            &[TIMER_SLOT, 0, routine(0), CONTEXT, 0, 2, 0],
        ),
        1
    );
    let timer = guest.u64_at(TIMER_SLOT);
    assert_ne!(timer, 0);

    // The timer fires immediately and is observed again when its two
    // millisecond re-arm deadline matures inside the first three millisecond
    // sleep. A second four millisecond sleep then passes the t=4 and t=6
    // deadlines without depending on the ordering of a deadline tie at wakeup.
    sleep_once(&mut guest, 3);
    assert_eq!(guest.u32_at(COUNT), 2);
    sleep_once(&mut guest, 4);
    assert_eq!(guest.u32_at(COUNT), 4);

    assert_eq!(guest.call("DeleteTimerQueueTimer", &[0, timer, 0]), 1);
    sleep_once(&mut guest, 10);
    assert_eq!(guest.u32_at(COUNT), 4);
}

#[test]
fn change_timer_rearms_live_timers_but_not_expired_one_shots() {
    let mut guest = Guest::new(IMPORTS, &[legacy_timer_callback()]);
    reset(&mut guest);

    assert_eq!(
        guest.call(
            "CreateTimerQueueTimer",
            &[TIMER_SLOT, 0, routine(0), CONTEXT, 10_000, 0, 0],
        ),
        1
    );
    let timer = guest.u64_at(TIMER_SLOT);
    assert_eq!(guest.call("ChangeTimerQueueTimer", &[0, timer, 0, 0]), 1);
    sleep_once(&mut guest, 1);
    assert_eq!(guest.u32_at(COUNT), 1);

    // Microsoft documents this as a successful no-op: an expired one-shot
    // cannot be resurrected into a periodic timer.
    assert_eq!(guest.call("ChangeTimerQueueTimer", &[0, timer, 0, 1]), 1);
    sleep_once(&mut guest, 5);
    assert_eq!(guest.u32_at(COUNT), 1);

    assert_eq!(guest.call("DeleteTimerQueueTimer", &[0, timer, 0]), 1);
}

#[test]
fn queue_deletion_cancels_timers_and_signals_immediate_completion_events() {
    let mut guest = Guest::new(IMPORTS, &[legacy_timer_callback()]);
    reset(&mut guest);
    let queue = guest.call("CreateTimerQueue", &[]);
    assert_ne!(queue, 0);
    assert_eq!(
        guest.call(
            "CreateTimerQueueTimer",
            &[TIMER_SLOT, queue, routine(0), CONTEXT, 10_000, 0, 0],
        ),
        1
    );
    let timer = guest.u64_at(TIMER_SLOT);
    let event = guest.call("CreateEventA", &[0, 1, 0, 0]);
    assert_ne!(event, 0);

    assert_eq!(guest.call("DeleteTimerQueueEx", &[queue, event]), 1);
    assert_eq!(guest.call("WaitForSingleObject", &[event, 0]), 0);
    sleep_once(&mut guest, 20);
    assert_eq!(guest.u32_at(COUNT), 0);

    // Queue deletion invalidates all timers that belonged to the queue.
    assert_eq!(guest.call("DeleteTimerQueueTimer", &[queue, timer, 0]), 0);
    assert_eq!(guest.error(), 6);
    assert_eq!(guest.call("CloseHandle", &[event]), 1);
}

#[test]
fn deleting_a_matured_timer_reports_io_pending_but_still_runs_its_callback() {
    let mut guest = Guest::new(IMPORTS, &[legacy_timer_callback()]);
    reset(&mut guest);

    assert_eq!(
        guest.call(
            "CreateTimerQueueTimer",
            &[TIMER_SLOT, 0, routine(0), CONTEXT, 0, 0, 0],
        ),
        1
    );
    let timer = guest.u64_at(TIMER_SLOT);

    // The timer matured before the cooperative pump selected it. Win32 keeps
    // that already-outstanding callback alive, while the notification-less
    // deletion itself reports ERROR_IO_PENDING.
    assert_eq!(guest.call("DeleteTimerQueueTimer", &[0, timer, 0]), 0);
    assert_eq!(guest.error(), 997);
    sleep_once(&mut guest, 1);
    assert_eq!(guest.u32_at(COUNT), 1);
    sleep_once(&mut guest, 5);
    assert_eq!(guest.u32_at(COUNT), 1);
}

#[test]
fn queue_deletion_retains_a_matured_callback_until_it_finishes() {
    let mut guest = Guest::new(IMPORTS, &[legacy_timer_callback()]);
    reset(&mut guest);
    let queue = guest.call("CreateTimerQueue", &[]);
    assert_ne!(queue, 0);
    assert_eq!(
        guest.call(
            "CreateTimerQueueTimer",
            &[TIMER_SLOT, queue, routine(0), CONTEXT, 0, 0, 0],
        ),
        1
    );
    let event = guest.call("CreateEventA", &[0, 1, 0, 0]);
    assert_ne!(event, 0);

    assert_eq!(guest.call("DeleteTimerQueueEx", &[queue, event]), 1);
    assert_eq!(guest.call("WaitForSingleObject", &[event, 0]), 258);
    sleep_once(&mut guest, 1);
    assert_eq!(guest.u32_at(COUNT), 1);
    assert_eq!(guest.call("WaitForSingleObject", &[event, 0]), 0);
    assert_eq!(guest.call("CloseHandle", &[event]), 1);
}

#[test]
fn invalid_arguments_and_unsupported_flag_combinations_are_rejected() {
    let mut guest = Guest::new(IMPORTS, &[legacy_timer_callback()]);
    reset(&mut guest);

    assert_eq!(
        guest.call(
            "CreateTimerQueueTimer",
            &[TIMER_SLOT, 0, 0, CONTEXT, 0, 0, 0],
        ),
        0
    );
    assert_eq!(guest.error(), 87);
    assert_eq!(
        guest.call(
            "CreateTimerQueueTimer",
            &[TIMER_SLOT, 0, routine(0), CONTEXT, 0, 1, 8],
        ),
        0
    );
    assert_eq!(guest.error(), 87);
    assert_eq!(
        guest.call(
            "CreateTimerQueueTimer",
            &[TIMER_SLOT, 0, routine(0), CONTEXT, 0, 0, 2],
        ),
        0
    );
    assert_eq!(guest.error(), 87);
    assert_eq!(
        guest.call(
            "CreateTimerQueueTimer",
            &[TIMER_SLOT, 0xDEAD, routine(0), CONTEXT, 0, 0, 0],
        ),
        0
    );
    assert_eq!(guest.error(), 6);
    assert_eq!(guest.call("DeleteTimerQueue", &[0]), 0);
    assert_eq!(guest.error(), 6);
}
