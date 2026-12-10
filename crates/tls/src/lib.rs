// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded protocol and certificate primitives for Xenora's synthetic local guest runtime.
#![forbid(unsafe_code)]

pub mod der;
pub mod pk;
pub mod pkcs7;
pub mod tls12;
pub mod x509;

/// Explicit failures at protocol, certificate and cryptographic boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidDer,
    Limit,
    Unsupported,
    InvalidInput,
    InvalidKey,
    InvalidSignature,
    InvalidCertificate,
    UntrustedRoot,
    CertificateExpired,
    InvalidUsage,
    WrongPrincipal,
    BadDigest,
    IncompleteMessage,
    InvalidRecord,
    InvalidState,
    Closed,
    NoSignature,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
