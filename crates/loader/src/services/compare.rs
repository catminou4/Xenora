// SPDX-License-Identifier: GPL-3.0-or-later
//
//! String comparison, classification and case mapping for the runtime's one
//! locale, English (United States). This is package 7, third part, of #459.
//!
//! What is implemented, and the honest scope:
//!
//! - `lstrlenA`/`lstrlenW`, `lstrcpyA`, `lstrcmpA`, `lstrcmpW` and
//!   `lstrcmpiA` are the simple byte and wide-unit operations their pages
//!   describe. The narrow forms read bytes; a program running with Xenora's
//!   UTF-8 process code page that passes non-ASCII text gets the byte-wise
//!   answer, which is documented here rather than hidden. `lstrcmpW` compares
//!   UTF-16 code units in numeric order; Windows uses en-US collation, so
//!   non-ASCII ordering can differ.
//! - `lstrcmpiA` folds case with the ASCII letters only. Windows uses the
//!   locale's case tables; for en-US every ASCII letter folds the same way,
//!   so the difference exists only for non-ASCII input, which no fixture
//!   uses yet.
//! - `CompareStringA`/`CompareStringW` compare in byte order with the
//!   ASCII-only fold when `NORM_IGNORECASE` is passed. Real Windows en-US
//!   comparison is linguistic: punctuation and case rank differently. No
//!   fixture depends on that yet, so Xenora documents the simplification
//!   instead of pretending to sort like Windows. `NORM_IGNORESYMBOLS` and
//!   the other modifier flags are refused with `ERROR_INVALID_PARAMETER`
//!   rather than silently ignored.
//! - `GetStringTypeW`, `LCMapStringW` and `CompareStringA/W` are served by
//!   the locale-aware engine in `services/nls`; this module keeps the `lstr*`
//!   byte and code-unit comparisons.

/// ASCII letter fold shared by the case-insensitive comparisons.
pub(super) fn fold(byte: u8) -> u8 {
    byte.to_ascii_lowercase()
}

/// Ordinal comparison of two byte strings, optionally ASCII case-folded.
/// Returns negative, zero or positive like the pages document.
pub(super) fn compare_bytes(left: &[u8], right: &[u8], ignore_case: bool) -> i32 {
    for (a, b) in left.iter().zip(right.iter()) {
        let (a, b) = if ignore_case {
            (fold(*a), fold(*b))
        } else {
            (*a, *b)
        };
        if a != b {
            return if a < b { -1 } else { 1 };
        }
    }
    (left.len() as i64 - right.len() as i64).signum() as i32
}
