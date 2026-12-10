//! Bounded synthetic HID 1.11 report descriptors and report manipulation.
//!
//! Item semantics follow USB HID 1.11 sections 6.2.2 and 8.3.
//! https://www.usb.org/sites/default/files/hid1_11.pdf
#![forbid(unsafe_code)]

pub mod bitfield;
pub mod descriptor;
pub mod devices;
pub mod report;

pub use bitfield::{extract_bits, insert_bits};
pub use descriptor::{Collection, Descriptor, Usage};
pub use devices::*;
pub use report::{Field, Report, ReportKind};

pub const MAX_DESCRIPTOR_BYTES: usize = 16_384;
pub const MAX_REPORT_BITS: u32 = 32_768;
const MAX_USAGES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Truncated,
    Limit,
    InvalidItem,
    InvalidRange,
    Unbalanced,
    MixedReportIds,
    Unsupported,
    InvalidBuffer,
    UsageNotFound,
    ValueOutOfRange,
    ArrayFull,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HID: {self:?}")
    }
}

impl std::error::Error for Error {}
