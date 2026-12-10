// SPDX-License-Identifier: GPL-3.0-or-later
//! Type serialization for a single object (MS-RPCE 2.2.6 and 2.2.7).
use crate::ndr::{self, Endian, Error, Graph, MAX_BYTES, Syntax, Type, aligned};

pub const NDR64_SYNTAX: [u8; 20] = [
    0x33, 0x05, 0x71, 0x71, 0xba, 0xbe, 0x37, 0x49, 0x83, 0x19, 0xb5, 0xdb, 0xef, 0x9c, 0xcc, 0x36,
    1, 0, 0, 0,
];
pub const NDR20_SYNTAX: [u8; 20] = [
    0x04, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11, 0x9f, 0xe8, 0x08, 0x00, 0x2b, 0x10, 0x48, 0x60,
    2, 0, 0, 0,
];
pub fn header_size(syntax: Syntax) -> usize {
    match syntax {
        Syntax::Ndr20 => 16,
        Syntax::Ndr64 => 80,
    }
}
pub fn header_size_for(syntax: Syntax, ty: &Type) -> usize {
    if syntax == Syntax::Ndr20 && matches!(ty, Type::Scalar(_)) {
        8
    } else {
        header_size(syntax)
    }
}
pub fn encode(syntax: Syntax, endian: Endian, ty: &Type, graph: &Graph) -> Result<Vec<u8>, Error> {
    let body = ndr::encode(syntax, endian, ty, graph)?;
    let alignment = if syntax == Syntax::Ndr64 { 16 } else { 8 };
    let body_length = aligned(body.len(), alignment)?;
    let length = u32::try_from(body_length).map_err(|_| Error::Limit)?;
    let mut bytes = match syntax {
        Syntax::Ndr20 => vec![1, endian.drep(), 8, 0, 0xcc, 0xcc, 0xcc, 0xcc],
        Syntax::Ndr64 => {
            let mut header = vec![2, 0x10, 64, 0];
            header.extend_from_slice(&[0xcc; 20]);
            header.extend_from_slice(&NDR64_SYNTAX);
            header.extend_from_slice(&[0; 20]);
            header
        }
    };
    let length_bytes = match endian {
        Endian::Little => length.to_le_bytes(),
        Endian::Big => length.to_be_bytes(),
    };
    let header_size = header_size_for(syntax, ty);
    if header_size != 8 {
        bytes.extend_from_slice(&length_bytes);
        bytes.resize(header_size, 0);
    }
    bytes.extend_from_slice(&body);
    let total = header_size
        .checked_add(body_length)
        .ok_or(Error::Overflow)?;
    if total > MAX_BYTES {
        return Err(Error::Limit);
    }
    bytes.resize(total, 0);
    Ok(bytes)
}
pub fn align_size(
    syntax: Syntax,
    endian: Endian,
    ty: &Type,
    graph: &Graph,
) -> Result<usize, Error> {
    Ok(encode(syntax, endian, ty, graph)?.len())
}
pub fn decode(syntax: Syntax, ty: &Type, bytes: &[u8]) -> Result<(Graph, usize), Error> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    let header_size = header_size_for(syntax, ty);
    let header = bytes.get(..header_size).ok_or(Error::Truncated)?;
    let endian = Endian::from_drep(u32::from(header[1]))?;
    let (length_offset, align) = match syntax {
        Syntax::Ndr20 if header[0] == 1 && header[2..4] == [8, 0] => (8, 8),
        Syntax::Ndr64
            if header[0] == 2
                && endian == Endian::Little
                && header[2..4] == [64, 0]
                && header[24..44] == NDR64_SYNTAX =>
        {
            (64, 16)
        }
        _ => return Err(Error::InvalidFormat),
    };
    if header_size == 8 {
        let Type::Scalar(scalar) = ty else {
            return Err(Error::InvalidFormat);
        };
        let length = aligned(scalar.wire_size(syntax), 8)?;
        let total = header_size + length;
        let body = bytes.get(header_size..total).ok_or(Error::Truncated)?;
        let (graph, _) = ndr::decode(syntax, endian, ty, body)?;
        return Ok((graph, total));
    }
    let length_bytes = header[length_offset..length_offset + 4]
        .try_into()
        .map_err(|_| Error::Truncated)?;
    let length = match endian {
        Endian::Little => u32::from_le_bytes(length_bytes),
        Endian::Big => u32::from_be_bytes(length_bytes),
    } as usize;
    if !length.is_multiple_of(align) {
        return Err(Error::InvalidFormat);
    }
    let total = header_size.checked_add(length).ok_or(Error::Overflow)?;
    let body = bytes.get(header_size..total).ok_or(Error::Truncated)?;
    let (graph, consumed) = ndr::decode(syntax, endian, ty, body)?;
    if aligned(consumed, align)? != length {
        return Err(Error::InvalidFormat);
    }
    Ok((graph, total))
}

// The procedure record profile follows the DCE Encoding Services v1 wire
// fields in Apple open-source dcerpc, commit
// bd29d09d098b8076d6653c877ca44cda3702d58f:
// dcerpc/include/dce/idlddefs.h (idl_es_pvt_header_t) and
// dcerpc/idl_lib/pickling.c (procedure header marshalling).
// The NDR64 transfer identifier in this envelope is a Xenora local extension;
// Windows MES procedure-pickling equivalence has not been established.

pub const PROCEDURE_HEADER_SIZE: usize = 56;

/// Identifiers use canonical little-endian UUID fields and interface-version
/// shorts, irrespective of the procedure data representation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcedureIdentity {
    pub syntax: Syntax,
    pub endian: Endian,
    pub interface: [u8; 20],
    pub number: u32,
}

fn procedure_drep(endian: Endian) -> u8 {
    match endian {
        Endian::Little => 1,
        Endian::Big => 0,
    }
}
fn parse_procedure_drep(byte: u8) -> Result<Endian, Error> {
    match byte {
        0 => Ok(Endian::Big),
        1 => Ok(Endian::Little),
        _ => Err(Error::InvalidDrep),
    }
}
fn swap_uuid_fields(identifier: &mut [u8; 20]) {
    identifier[..4].reverse();
    identifier[4..6].reverse();
    identifier[6..8].reverse();
}
fn swap_syntax_id(identifier: &mut [u8; 20]) {
    swap_uuid_fields(identifier);
    // DCE rpc_syntax_id_t represents version as a single unsigned long.
    identifier[16..20].reverse();
}
fn swap_interface_id(identifier: &mut [u8; 20]) {
    swap_uuid_fields(identifier);
    // rpc_if_id_t carries separate major and minor unsigned shorts.
    identifier[16..18].reverse();
    identifier[18..20].reverse();
}

pub fn procedure_header(identity: ProcedureIdentity) -> Result<Vec<u8>, Error> {
    if identity.number == u32::MAX {
        return Err(Error::InvalidFormat);
    }
    if identity.syntax == Syntax::Ndr64 && identity.endian != Endian::Little {
        return Err(Error::InvalidDrep);
    }
    let drep = procedure_drep(identity.endian);
    let mut syntax = match identity.syntax {
        Syntax::Ndr20 => NDR20_SYNTAX,
        Syntax::Ndr64 => NDR64_SYNTAX,
    };
    let mut interface = identity.interface;
    let number = match identity.endian {
        Endian::Little => identity.number.to_le_bytes(),
        Endian::Big => {
            swap_syntax_id(&mut syntax);
            swap_interface_id(&mut interface);
            identity.number.to_be_bytes()
        }
    };
    let mut header = Vec::with_capacity(PROCEDURE_HEADER_SIZE);
    header.extend_from_slice(&[1, drep, 0, 0]);
    header.extend_from_slice(&syntax);
    header.extend_from_slice(&interface);
    header.extend_from_slice(&number);
    header.extend_from_slice(&[drep, 0, 0, 0]);
    header.resize(PROCEDURE_HEADER_SIZE, 0);
    Ok(header)
}

pub fn read_procedure_header(bytes: &[u8]) -> Result<ProcedureIdentity, Error> {
    let header = bytes.get(..PROCEDURE_HEADER_SIZE).ok_or(Error::Truncated)?;
    if header[0] != 1 {
        return Err(Error::InvalidFormat);
    }
    let header_endian = parse_procedure_drep(header[1])?;
    let endian = parse_procedure_drep(header[48])?;
    // The local profile uses ASCII, IEEE floating point and zero reserved bits.
    if header[49..52] != [0; 3] {
        return Err(Error::InvalidDrep);
    }
    let mut syntax: [u8; 20] = header[4..24].try_into().map_err(|_| Error::Truncated)?;
    let mut interface: [u8; 20] = header[24..44].try_into().map_err(|_| Error::Truncated)?;
    let number_bytes = header[44..48].try_into().map_err(|_| Error::Truncated)?;
    let number = match header_endian {
        Endian::Little => u32::from_le_bytes(number_bytes),
        Endian::Big => {
            swap_syntax_id(&mut syntax);
            swap_interface_id(&mut interface);
            u32::from_be_bytes(number_bytes)
        }
    };
    if number == u32::MAX {
        return Err(Error::InvalidFormat);
    }
    let syntax = match syntax {
        NDR20_SYNTAX => Syntax::Ndr20,
        NDR64_SYNTAX => {
            if header_endian != Endian::Little || endian != Endian::Little {
                return Err(Error::InvalidDrep);
            }
            Syntax::Ndr64
        }
        _ => return Err(Error::Unsupported),
    };
    Ok(ProcedureIdentity {
        syntax,
        endian,
        interface,
        number,
    })
}

/// Encode one complete procedure record starting at an eight-byte-aligned
/// offset in an Encoding Services stream. Parameter layout determines length;
/// the DCE envelope carries no private byte count.
pub fn encode_procedure(
    identity: ProcedureIdentity,
    params: &[(Type, Graph)],
) -> Result<Vec<u8>, Error> {
    let mut bytes = procedure_header(identity)?;
    let body = ndr::encode_parameters(identity.syntax, identity.endian, params)?;
    let total = aligned(
        bytes.len().checked_add(body.len()).ok_or(Error::Overflow)?,
        8,
    )?;
    if total > MAX_BYTES {
        return Err(Error::Limit);
    }
    bytes.extend_from_slice(&body);
    bytes.resize(total, 0);
    Ok(bytes)
}

/// Decode one procedure record, including its trailing alignment bytes.
/// A subsequent record is left unconsumed.
pub fn decode_procedure(
    types: &[Type],
    bytes: &[u8],
) -> Result<(ProcedureIdentity, Vec<Graph>, usize), Error> {
    match decode_procedure_progress(types, bytes)? {
        ProcedureProgress::Complete(identity, graphs, consumed) => Ok((identity, graphs, consumed)),
        ProcedureProgress::NeedBytes(_) => Err(Error::Truncated),
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum ProcedureProgress {
    Complete(ProcedureIdentity, Vec<Graph>, usize),
    /// Minimum absolute length of the procedure prefix required to continue.
    NeedBytes(usize),
}

/// Decode a procedure or report the exact next prefix length needed. This
/// permits incremental callbacks to request known spans without read-ahead
/// into the next procedure record.
pub fn decode_procedure_progress(types: &[Type], bytes: &[u8]) -> Result<ProcedureProgress, Error> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::Limit);
    }
    if bytes.len() < PROCEDURE_HEADER_SIZE {
        return Ok(ProcedureProgress::NeedBytes(PROCEDURE_HEADER_SIZE));
    }
    let identity = read_procedure_header(bytes)?;
    let (graphs, consumed) = match ndr::decode_parameters_progress(
        identity.syntax,
        identity.endian,
        types,
        &bytes[PROCEDURE_HEADER_SIZE..],
    )? {
        ndr::ParameterProgress::Complete(graphs, consumed) => (graphs, consumed),
        ndr::ParameterProgress::NeedBytes(required) => {
            let total = PROCEDURE_HEADER_SIZE
                .checked_add(required)
                .ok_or(Error::Overflow)?;
            if total > MAX_BYTES {
                return Err(Error::Limit);
            }
            return Ok(ProcedureProgress::NeedBytes(total));
        }
    };
    let total = aligned(
        PROCEDURE_HEADER_SIZE
            .checked_add(consumed)
            .ok_or(Error::Overflow)?,
        8,
    )?;
    if total > MAX_BYTES {
        return Err(Error::Limit);
    }
    if total > bytes.len() {
        return Ok(ProcedureProgress::NeedBytes(total));
    }
    Ok(ProcedureProgress::Complete(identity, graphs, total))
}
