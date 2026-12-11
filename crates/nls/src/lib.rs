// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]

//! Original, dependency-free Unicode and Win32 NLS primitives.

pub mod classification;
pub mod collation;
pub mod idna;
pub mod locale;
pub mod normalization;
pub mod number;
pub mod timezone;
pub mod ucd;

/// Errors reported by the pure, bounded NLS primitives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NlsError {
    InvalidParameter,
    InvalidFlags,
    InvalidUnicode,
    InvalidName,
    InsufficientBuffer,
    Overflow,
    Unsupported,
    InvalidTime,
}
