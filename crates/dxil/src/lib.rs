// SPDX-License-Identifier: GPL-3.0-or-later
//! Original, bounded reader and execution profile for public Shader Model 6 DXIL.
#![forbid(unsafe_code)]

pub mod bitcode;
pub mod bitstream;
pub mod dxil;
pub mod interp;
pub mod msl;
pub mod validate;

use bitcode::{Block, ProgramHeader};
use dxil::{Module, Stage};
use xenora_dxbc::container::Container;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Container(xenora_dxbc::DxbcError),
    InvalidContainer(&'static str),
    InvalidBitcode(&'static str),
    InvalidDxil(&'static str),
    Unsupported(&'static str),
    Limit(&'static str),
    Execution(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Container(error) => write!(f, "{error}"),
            Self::InvalidContainer(message) => write!(f, "DXIL container: {message}"),
            Self::InvalidBitcode(message) => write!(f, "LLVM bitcode: {message}"),
            Self::InvalidDxil(message) => write!(f, "DXIL validation: {message}"),
            Self::Unsupported(message) => write!(f, "DXIL unsupported: {message}"),
            Self::Limit(message) => write!(f, "DXIL limit: {message}"),
            Self::Execution(message) => write!(f, "DXIL execution: {message}"),
        }
    }
}
impl std::error::Error for Error {}

const MAX_CONTAINER_BYTES: usize = 16 * 1024 * 1024;
const MAX_CONTAINER_PARTS: u32 = 4096;

/// Decode the token stream of an executable DXIL or reflection STAT part.
/// The outer DXBC digest and chunk boundaries are checked by xenora-dxbc.
/// STAT is an inspection-only input and cannot be executed by `parse_dxbc`.
pub fn inspect_part(bytes: &[u8], tag: [u8; 4]) -> Result<(ProgramHeader, Vec<Block>), Error> {
    if bytes.len() > MAX_CONTAINER_BYTES {
        return Err(Error::Limit("container byte size"));
    }
    if !matches!(&tag, b"DXIL" | b"STAT") {
        return Err(Error::InvalidContainer("not a bitcode program part"));
    }
    // Bound the existing container parser's allocation independently of the
    // encoded byte length, before its chunk-offset table is materialized.
    let count = bytes
        .get(28..32)
        .ok_or(Error::InvalidContainer("truncated container header"))?;
    if u32::from_le_bytes(count.try_into().expect("four-byte part count")) > MAX_CONTAINER_PARTS {
        return Err(Error::Limit("container part count"));
    }
    let container = Container::parse(bytes).map_err(Error::Container)?;
    let mut parts = container.chunks.iter().filter(|chunk| chunk.fourcc == tag);
    let part = parts
        .next()
        .ok_or(Error::InvalidContainer("missing program part"))?;
    if parts.next().is_some() {
        return Err(Error::InvalidContainer("duplicate program part"));
    }
    let (header, payload) = bitcode::program_bitcode(part.data)?;
    Ok((header, bitcode::parse_bitcode(payload)?))
}

/// Decode an executable SM6 DXIL part and validate its header and semantic IR.
pub fn parse_dxbc(bytes: &[u8]) -> Result<Module, Error> {
    let (header, blocks) = inspect_part(bytes, *b"DXIL")?;
    let stage = match header.shader_kind {
        0 => Stage::Pixel,
        1 => Stage::Vertex,
        5 => Stage::Compute,
        13 => Stage::Mesh,
        14 => Stage::Amplification,
        _ => return Err(Error::Unsupported("shader stage")),
    };
    if header.shader_major != 6 || header.shader_minor > 6 {
        return Err(Error::Unsupported("shader model"));
    }
    let module = dxil::decode_ir(&blocks)?;
    if module.stage != stage
        || module.shader_model
            != (
                u32::from(header.shader_major),
                u32::from(header.shader_minor),
            )
        || module.dxil_version != (u32::from(header.dxil_major), u32::from(header.dxil_minor))
    {
        return Err(Error::InvalidDxil("shader header and metadata disagree"));
    }
    validate::validate(&module)?;
    Ok(module)
}
