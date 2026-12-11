// SPDX-License-Identifier: GPL-3.0-or-later
//! Original Shader Model 4/5 bytecode reader.
#![forbid(unsafe_code)]

pub mod color_format;
pub mod container;
pub mod decode;
pub mod dimensional_texture;
pub mod disasm;
pub mod interp;
pub mod msl;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DxbcError {
    pub offset: usize,
    pub message: String,
}

impl DxbcError {
    pub fn new(offset: usize, message: impl Into<String>) -> Self {
        Self {
            offset,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for DxbcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "DXBC DWORD {}: {}", self.offset, self.message)
    }
}

impl std::error::Error for DxbcError {}
