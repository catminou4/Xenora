// SPDX-License-Identifier: GPL-3.0-or-later

//! Clean-room bounded parser of MSF 7.0 PDB files: stream directory, the
//! PDB information stream with its named-stream table, the DBI stream with
//! modules and source file information, CodeView symbol records and the C13
//! line tables that map addresses to source file, line and column.
//!
//! Everything is written from the public Microsoft and LLVM documentation of
//! the PDB format. No implementation of another parser was consulted. The
//! parser never panics on untrusted input: every read is bounds-checked,
//! every count is bounded and every structure is validated before use.

#![forbid(unsafe_code)]

mod msf;
mod parse;
mod symbols;

pub use parse::{DbiModule, FileLines, LineEntry, Pdb, SectionRange};
pub use symbols::{Symbol, SymbolKind};

/// The failure modes of the parser. They are intentionally coarse: the
/// boundary only needs to tell an absent or foreign file from a real one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The file is not an MSF 7.0 container.
    NotMsf,
    /// The file ends before a structure it must hold.
    Truncated,
    /// A structure contradicts the documented format.
    Invalid(&'static str),
}

impl core::fmt::Display for Error {
    fn fmt(&self, out: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::NotMsf => write!(out, "not an MSF 7.0 file"),
            Error::Truncated => write!(out, "truncated file"),
            Error::Invalid(reason) => write!(out, "invalid file: {reason}"),
        }
    }
}

impl std::error::Error for Error {}
