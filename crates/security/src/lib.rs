// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded guest security identifiers, access-control lists and descriptors.
//!
//! Wire layouts follow publicly documented MS-DTYP sections 2.4 and 2.5.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod dtyp;
mod sddl;
mod token;
pub use dtyp::*;
pub use sddl::SddlContext;
pub use token::*;

/// Parse or encoding failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Invalid security identifier.
    InvalidSid,
    /// Invalid access-control list.
    InvalidAcl,
    /// Invalid access-control entry.
    InvalidAce,
    /// Invalid security descriptor.
    InvalidDescriptor,
    /// Invalid descriptor string.
    InvalidSddl,
    /// Unsupported security structure.
    Unsupported,
    /// Field exceeds its representable size.
    Overflow,
}
