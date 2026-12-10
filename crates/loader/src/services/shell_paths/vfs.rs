// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest-path probes over the synthetic `C:` and `P:` drives.
//!
//! The shell path existence services answer from the same object table as the
//! file services: a path is probed exactly as opening or creating it would
//! resolve it, and no host path is ever consulted.

use crate::memory::MemoryError;
use crate::runtime::ServiceContext;

use super::super::files::{self, GuestPathProbe};
use super::text::{self, Text, Unit};

/// What one guest path names, as an existence service reports it.
pub(super) enum Probe {
    File,
    Directory,
    /// A well-formed path with nothing at that name; the Win32 error to report.
    Missing(u32),
    /// The pointer was null or the string was longer than `MAX_PATH`.
    Invalid,
}

/// Probes a path of either width in the synthetic drives.
pub(super) fn probe<U: Unit>(
    context: &ServiceContext<'_>,
    address: u64,
) -> Result<Probe, MemoryError> {
    match text::read_text::<U>(context.memory, address, super::MAX_PATH - 1)? {
        Text::Units(units) => {
            let name = text::to_string(&units);
            Ok(match files::probe_guest_text(context.state, &name) {
                GuestPathProbe::File => Probe::File,
                GuestPathProbe::Directory => Probe::Directory,
                GuestPathProbe::Missing(code) => Probe::Missing(code),
            })
        }
        Text::Null | Text::TooLong => Ok(Probe::Invalid),
    }
}
