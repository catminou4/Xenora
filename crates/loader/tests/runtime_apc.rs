// SPDX-License-Identifier: GPL-3.0-or-later

//! User-APC service validation through the guest import table.

mod support;

use support::*;

const KERNEL32: &str = "kernel32.dll";
const NTDLL: &str = "ntdll.dll";
const PROCESS_THREADS_2: &str = "api-ms-win-core-processthreads-l1-1-2.dll";

const IMPORTS: &[(&str, &str)] = &[
    (KERNEL32, "GetLastError"),
    (KERNEL32, "QueueUserAPC"),
    (PROCESS_THREADS_2, "QueueUserAPC2"),
    (NTDLL, "NtQueueApcThread"),
    (NTDLL, "NtTestAlert"),
];

#[test]
fn apc_services_reject_invalid_arguments_through_the_import_table() {
    let mut guest = Guest::new(IMPORTS, &[]);

    assert_eq!(guest.call("QueueUserAPC", &[0, u64::MAX - 1, 0]), 0);
    assert_eq!(guest.error(), 87);
    assert_eq!(guest.call("QueueUserAPC", &[0x2000, 0xDEAD, 0]), 0);
    assert_eq!(guest.error(), 6);
    assert_eq!(guest.call("QueueUserAPC2", &[0x2000, 0xDEAD, 0, 2]), 0);
    assert_eq!(guest.error(), 87);
    assert_ne!(
        guest.call("NtQueueApcThread", &[0xDEAD, 0x2000, 1, 2, 3]),
        0
    );
    assert_eq!(guest.call("NtTestAlert", &[]), 0);
}
