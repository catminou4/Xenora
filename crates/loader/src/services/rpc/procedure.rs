// SPDX-License-Identifier: GPL-3.0-or-later

//! Win64 interpreted procedure metadata. Layouts follow the public Microsoft
//! RPC procedure format-string documentation and SDK declarations in rpcndr.h
//! and ndr64types.h. All addresses belong to guest memory.

use super::marshal::{BAD_STUB, GuestFormat, parse_type20};
use crate::memory::GuestMemory;
use std::collections::BTreeSet;
use xenora_rpc::{
    ndr::{self, Scalar, Syntax, Type},
    ndr64,
};

const UNSUPPORTED_SYNTAX: u32 = 1730;
const UNKNOWN_INTERFACE: u32 = 1717;
const PROCNUM_OUT_OF_RANGE: u32 = 1745;
const MAX_SLOTS: usize = 36;
const MAX_SYNTAXES: u64 = 16;
const MAX_PROCEDURES: u32 = 4096;

const NDR20_ID: [u8; 20] = [
    0x04, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11, 0x9f, 0xe8, 0x08, 0x00, 0x2b, 0x10, 0x48, 0x60,
    2, 0, 0, 0,
];
const NDR64_ID: [u8; 20] = [
    0x33, 0x05, 0x71, 0x71, 0xba, 0xbe, 0x37, 0x49, 0x83, 0x19, 0xb5, 0xdb, 0xef, 0x9c, 0xcc, 0x36,
    1, 0, 0, 0,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum BindingSource {
    Explicit {
        slot: usize,
        indirect: bool,
        context: bool,
    },
    Implicit,
    Auto,
    Callback,
    None,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Parameter {
    pub ty: Type,
    pub slot: usize,
    pub input: bool,
    pub output: bool,
    pub returns: bool,
    pub by_ref: bool,
    pub by_value: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Procedure {
    pub syntax: Syntax,
    pub number: u32,
    pub params: Vec<Parameter>,
    pub slots: usize,
    pub stub: u64,
    pub binding: BindingSource,
    pub interface: [u8; 20],
    pub interface_address: u64,
    /// Bit zero admits encoding, bit one decoding. Ordinary calls use zero.
    pub encoding: u8,
}

fn add(address: u64, offset: u64) -> Result<u64, u32> {
    address.checked_add(offset).ok_or(BAD_STUB)
}

fn u8_at(memory: &GuestMemory, address: u64, offset: u64) -> Result<u8, u32> {
    memory.read_u8(add(address, offset)?).map_err(|_| BAD_STUB)
}

fn u16_at(memory: &GuestMemory, address: u64, offset: u64) -> Result<u16, u32> {
    memory.read_u16(add(address, offset)?).map_err(|_| BAD_STUB)
}

fn u32_at(memory: &GuestMemory, address: u64, offset: u64) -> Result<u32, u32> {
    memory.read_u32(add(address, offset)?).map_err(|_| BAD_STUB)
}

fn u64_at(memory: &GuestMemory, address: u64, offset: u64) -> Result<u64, u32> {
    memory.read_u64(add(address, offset)?).map_err(|_| BAD_STUB)
}

fn id_at(memory: &GuestMemory, address: u64, offset: u64) -> Result<[u8; 20], u32> {
    let mut id = [0; 20];
    memory
        .read_bytes(add(address, offset)?, &mut id)
        .map_err(|_| BAD_STUB)?;
    Ok(id)
}

fn interface_id(memory: &GuestMemory, address: u64) -> Result<[u8; 20], u32> {
    if address == 0 || u32_at(memory, address, 0)? < 24 {
        return Err(UNKNOWN_INTERFACE);
    }
    id_at(memory, address, 4)
}

fn stack_slots(size: u32) -> Result<usize, u32> {
    let slots = size as usize / 8;
    if !size.is_multiple_of(8) || slots > MAX_SLOTS {
        return Err(BAD_STUB);
    }
    Ok(slots)
}

fn slot(offset: u32, slots: usize) -> Result<usize, u32> {
    let index = offset as usize / 8;
    if !offset.is_multiple_of(8) || index >= slots {
        return Err(BAD_STUB);
    }
    Ok(index)
}

fn explicit_binding(
    memory: &GuestMemory,
    address: u64,
    slots: usize,
    syntax: Syntax,
) -> Result<(BindingSource, u64), u32> {
    let code = u8_at(memory, address, 0)?;
    let flags = u8_at(memory, address, 1)?;
    let (primitive, context) = match syntax {
        Syntax::Ndr20 => (0x32, 0x30),
        Syntax::Ndr64 => (0x72, 0x70),
    };
    if code != primitive && code != context {
        return Err(BAD_STUB);
    }
    let context = code == context;
    let length = if context || syntax == Syntax::Ndr64 {
        6
    } else {
        4
    };
    // Read the entire explicit handle record, including trailing indices.
    let _ = u8_at(memory, address, length - 1)?;
    if !context && flags & !0x80 != 0 {
        return Err(BAD_STUB);
    }
    Ok((
        BindingSource::Explicit {
            slot: slot(u16_at(memory, address, 2)?.into(), slots)?,
            indirect: flags & 0x80 != 0,
            context,
        },
        length,
    ))
}

fn parameter(ty: Type, flags: u16, slot: usize) -> Result<Parameter, u32> {
    let returns = flags & 0x20 != 0;
    let input = flags & 0x08 != 0;
    let output = flags & 0x10 != 0;
    let by_value = flags & 0x80 != 0;
    let simple_ref = flags & 0x100 != 0;
    if flags & 0x604 != 0
        || !(input || output || returns)
        || (returns && input)
        || (by_value && (simple_ref || output && !returns))
    {
        return Err(BAD_STUB);
    }
    let compound = !matches!(
        ty,
        Type::Scalar(_) | Type::Pointer { .. } | Type::ContextHandle
    );
    let by_ref = simple_ref
        || (compound
            && (!by_value || !matches!(ty.native_size().map_err(|_| BAD_STUB)?, 1 | 2 | 4 | 8)));
    if matches!(ty, Type::Scalar(Scalar::Float | Scalar::Double)) && !by_ref {
        // The callback interface currently does not carry Win64 FP arguments.
        return Err(BAD_STUB);
    }
    if returns && (!matches!(ty, Type::Scalar(_)) || by_ref)
        || output
            && !returns
            && !by_ref
            && !matches!(ty, Type::Pointer { .. } | Type::ContextHandle)
    {
        return Err(BAD_STUB);
    }
    Ok(Parameter {
        ty,
        slot,
        input,
        output,
        returns,
        by_ref,
        by_value,
    })
}

fn context_type(ty: &Type) -> bool {
    match ty {
        Type::ContextHandle => true,
        Type::Pointer { target, .. } => matches!(**target, Type::ContextHandle),
        _ => false,
    }
}

fn ignored(binding: BindingSource, index: usize, flags: u16) -> Result<(), u32> {
    if !matches!(binding, BindingSource::Explicit { slot, context: false, .. } if slot == index)
        || flags & 0x38 != 0x08
    {
        return Err(BAD_STUB);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn finish(
    memory: &GuestMemory,
    syntax: Syntax,
    number: u32,
    stub: u64,
    slots: usize,
    binding: BindingSource,
    params: Vec<Parameter>,
    has_return: bool,
    encoding: u8,
) -> Result<Procedure, u32> {
    if params.iter().filter(|p| p.returns).count() != usize::from(has_return)
        || params.iter().any(|p| p.returns && p.slot + 1 != slots)
    {
        return Err(BAD_STUB);
    }
    if let BindingSource::Explicit { slot, context, .. } = binding {
        if context {
            if !params.iter().any(|p| p.slot == slot && context_type(&p.ty)) {
                return Err(BAD_STUB);
            }
        } else if params.iter().any(|p| p.slot == slot) {
            return Err(BAD_STUB);
        }
    }
    let omitted_handle = usize::from(matches!(
        binding,
        BindingSource::Explicit { context: false, .. }
    ));
    if params.len() + omitted_handle != slots {
        return Err(BAD_STUB);
    }
    let interface_address = u64_at(memory, stub, 0)?;
    let interface = if interface_address == 0 {
        [0; 20] // serialization-only stubs need no registered RPC interface
    } else {
        interface_id(memory, interface_address)?
    };
    Ok(Procedure {
        syntax,
        number,
        params,
        slots,
        stub,
        binding,
        interface,
        interface_address,
        encoding,
    })
}

pub(super) fn parse20(memory: &GuestMemory, stub: u64, format: u64) -> Result<Procedure, u32> {
    parse20_with_types(memory, stub, format, None, false)
}

pub(super) fn parse20_mes(memory: &GuestMemory, stub: u64, format: u64) -> Result<Procedure, u32> {
    parse20_with_types(memory, stub, format, None, true)
}

fn parse20_with_types(
    memory: &GuestMemory,
    stub: u64,
    format: u64,
    syntax_types: Option<u64>,
    pickling: bool,
) -> Result<Procedure, u32> {
    let handle = u8_at(memory, format, 0)?;
    let oi = u8_at(memory, format, 1)?;
    // Encode/decode are the non-object pickling interpretations of
    // these flags. Ordinary RPC refuses the overloaded fault-status forms.
    let encoding = (oi >> 4) & 3;
    if oi & 0x86 != 0 || (pickling != (encoding != 0)) {
        return Err(BAD_STUB);
    }
    let mut cursor = if oi & 0x08 != 0 {
        let flags = u32_at(memory, format, 2)?;
        if flags != 0 {
            return Err(BAD_STUB);
        }
        add(format, 6)?
    } else {
        add(format, 2)?
    };
    let number = u32::from(u16_at(memory, cursor, 0)?);
    let slots = stack_slots(u16_at(memory, cursor, 2)?.into())?;
    cursor = add(cursor, 4)?;
    let binding = match handle {
        0 if pickling && u64_at(memory, stub, 0)? == 0 => BindingSource::None,
        0 => {
            let (binding, size) = explicit_binding(memory, cursor, slots, Syntax::Ndr20)?;
            cursor = add(cursor, size)?;
            binding
        }
        0x32 => BindingSource::Implicit,
        0x33 => BindingSource::Auto,
        0x34 => BindingSource::Callback,
        _ => return Err(BAD_STUB),
    };
    let options = u8_at(memory, cursor, 4)?;
    let count = usize::from(u8_at(memory, cursor, 5)?);
    if options & 0xb8 != 0 || count > MAX_SLOTS {
        return Err(BAD_STUB);
    }
    cursor = add(cursor, 6)?;
    let mut robust = false;
    if options & 0x40 != 0 {
        let extension_size = u8_at(memory, cursor, 0)?;
        let flags = u8_at(memory, cursor, 1)?;
        if extension_size < 8 || flags & !7 != 0 {
            return Err(BAD_STUB);
        }
        let _ = u8_at(memory, cursor, u64::from(extension_size - 1))?;
        robust = flags & 1 != 0;
        cursor = add(cursor, u64::from(extension_size))?;
    }

    let mut seen = BTreeSet::new();
    let mut params = Vec::with_capacity(count);
    for _ in 0..count {
        let flags = u16_at(memory, cursor, 0)?;
        let index = slot(u16_at(memory, cursor, 2)?.into(), slots)?;
        let type_word = u16_at(memory, cursor, 4)?;
        cursor = add(cursor, 6)?;
        if !seen.insert(index) || flags & 0x1800 != 0 {
            return Err(BAD_STUB);
        }
        let ty = if flags & 0x40 != 0 {
            if type_word > u16::from(u8::MAX) {
                return Err(BAD_STUB);
            }
            if type_word == 0x0f {
                ignored(binding, index, flags)?;
                continue;
            }
            Type::Scalar(ndr::scalar_from_format(type_word as u8).map_err(|_| BAD_STUB)?)
        } else {
            let types = match syntax_types {
                Some(types) => types,
                None => u64_at(memory, stub, 64)?,
            };
            if types == 0 {
                return Err(BAD_STUB);
            }
            parse_type20(memory, stub, add(types, type_word.into())?, robust)?
        };
        params.push(parameter(ty, flags, index)?);
    }
    finish(
        memory,
        Syntax::Ndr20,
        number,
        stub,
        slots,
        binding,
        params,
        options & 4 != 0,
        encoding,
    )
}

pub(super) fn parse64(memory: &GuestMemory, stub: u64, format: u64) -> Result<Procedure, u32> {
    parse64_for(memory, stub, format, false)
}

fn parse64_for(
    memory: &GuestMemory,
    stub: u64,
    format: u64,
    pickling: bool,
) -> Result<Procedure, u32> {
    let flags = u32_at(memory, format, 0)?;
    let encoding = ((flags >> 10) & 3) as u8;
    let slots = stack_slots(u32_at(memory, format, 4)?)?;
    let rpc_flags = u16_at(memory, format, 16)?;
    let count = usize::from(u16_at(memory, format, 20)?);
    let extension_size = u64::from(u16_at(memory, format, 22)?);
    if count > MAX_SLOTS
        || pickling != (encoding != 0)
        || extension_size > 8
        || rpc_flags != 0
        || flags & (0xf800_0000 | 0x0400_0000 | 0x0080_0000 | 0x0010_0000 | 0x0001_e300) != 0
    {
        return Err(BAD_STUB);
    }
    let extension = add(format, 24)?;
    let binding = match flags & 7 {
        0 if extension_size == 8 => {
            let (binding, _) = explicit_binding(memory, extension, slots, Syntax::Ndr64)?;
            if u16_at(memory, extension, 6)? != 0 {
                return Err(BAD_STUB);
            }
            binding
        }
        2 => BindingSource::Implicit,
        3 => BindingSource::Auto,
        4 => BindingSource::Callback,
        5 => BindingSource::None,
        _ => return Err(BAD_STUB),
    };
    if extension_size != 0 && extension_size != 8 {
        return Err(BAD_STUB);
    }
    let mut cursor = add(extension, extension_size)?;
    let mut seen = BTreeSet::new();
    let mut params = Vec::with_capacity(count);
    for _ in 0..count {
        let format = u64_at(memory, cursor, 0)?;
        let attributes = u16_at(memory, cursor, 8)?;
        let reserved = u16_at(memory, cursor, 10)?;
        let index = slot(u32_at(memory, cursor, 12)?, slots)?;
        cursor = add(cursor, 16)?;
        if !seen.insert(index) || reserved != 0 || format == 0 || attributes & 0x7800 != 0 {
            return Err(BAD_STUB);
        }
        if u8_at(memory, format, 0)? == 0x12 {
            ignored(binding, index, attributes)?;
            continue;
        }
        let ty = ndr64::parse_ndr64(&GuestFormat(memory), format).map_err(|_| BAD_STUB)?;
        params.push(parameter(ty, attributes, index)?);
    }
    finish(
        memory,
        Syntax::Ndr64,
        0,
        stub,
        slots,
        binding,
        params,
        flags & 0x80000 != 0,
        encoding,
    )
}

fn syntax(id: [u8; 20]) -> Option<Syntax> {
    match id {
        NDR20_ID => Some(Syntax::Ndr20),
        NDR64_ID => Some(Syntax::Ndr64),
        _ => None,
    }
}

struct FormatTable {
    syntax: Syntax,
    procedures: u64,
    offsets: u64,
    types: Option<u64>,
}

impl FormatTable {
    fn procedure(
        &self,
        memory: &GuestMemory,
        stub: u64,
        number: u32,
        pickling: bool,
    ) -> Result<Procedure, u32> {
        if self.offsets == 0 {
            return Err(BAD_STUB);
        }
        match self.syntax {
            Syntax::Ndr20 => {
                if self.procedures == 0 {
                    return Err(BAD_STUB);
                }
                let offset = u16_at(memory, self.offsets, u64::from(number) * 2)?;
                if offset == u16::MAX {
                    return Err(PROCNUM_OUT_OF_RANGE);
                }
                let procedure = parse20_with_types(
                    memory,
                    stub,
                    add(self.procedures, offset.into())?,
                    self.types,
                    pickling,
                )?;
                if procedure.number != number {
                    return Err(BAD_STUB);
                }
                Ok(procedure)
            }
            Syntax::Ndr64 => {
                let format = u64_at(memory, self.offsets, u64::from(number) * 8)?;
                if format == 0 {
                    return Err(PROCNUM_OUT_OF_RANGE);
                }
                let mut procedure = if pickling {
                    parse64_for(memory, stub, format, true)?
                } else {
                    parse64(memory, stub, format)?
                };
                procedure.number = number;
                Ok(procedure)
            }
        }
    }
}

fn tables(memory: &GuestMemory, info: u64, server: bool) -> Result<Vec<FormatTable>, u32> {
    let (proc_offset, syntax_offset) = if server { (16, 40) } else { (8, 24) };
    let count = u64_at(memory, info, syntax_offset + 8)?;
    let entries = u64_at(memory, info, syntax_offset + 16)?;
    let transfer = u64_at(memory, info, syntax_offset)?;
    if count > MAX_SYNTAXES {
        return Err(BAD_STUB);
    }
    let mut tables = Vec::new();
    if count != 0 {
        if entries == 0 {
            return Err(BAD_STUB);
        }
        for index in 0..count {
            let base = add(entries, index * 80)?;
            if let Some(syntax) = syntax(id_at(memory, base, 0)?) {
                if tables
                    .iter()
                    .any(|table: &FormatTable| table.syntax == syntax)
                {
                    return Err(BAD_STUB);
                }
                let types = u64_at(memory, base, 48)?;
                tables.push(FormatTable {
                    syntax,
                    procedures: u64_at(memory, base, 32)?,
                    offsets: u64_at(memory, base, 40)?,
                    types: (types != 0).then_some(types),
                });
            }
        }
    } else {
        let syntax = if transfer == 0 {
            Syntax::Ndr20
        } else {
            syntax(id_at(memory, transfer, 0)?).ok_or(UNSUPPORTED_SYNTAX)?
        };
        tables.push(FormatTable {
            syntax,
            procedures: u64_at(memory, info, proc_offset)?,
            offsets: u64_at(memory, info, proc_offset + 8)?,
            types: None,
        });
    }
    Ok(tables)
}

pub(super) fn proxy_procedure(
    memory: &GuestMemory,
    proxy: u64,
    number: u32,
) -> Result<Procedure, u32> {
    if number >= MAX_PROCEDURES {
        return Err(PROCNUM_OUT_OF_RANGE);
    }
    let stub = u64_at(memory, proxy, 0)?;
    let tables = tables(memory, proxy, false)?;
    let selected = tables
        .iter()
        .find(|t| t.syntax == Syntax::Ndr64)
        .or_else(|| tables.iter().find(|t| t.syntax == Syntax::Ndr20))
        .ok_or(UNSUPPORTED_SYNTAX)?;
    selected.procedure(memory, stub, number, false)
}

pub(super) fn proxy_procedure_for_syntax(
    memory: &GuestMemory,
    proxy: u64,
    number: u32,
    requested_syntax: Syntax,
) -> Result<Procedure, u32> {
    if number >= MAX_PROCEDURES {
        return Err(PROCNUM_OUT_OF_RANGE);
    }
    let stub = u64_at(memory, proxy, 0)?;
    tables(memory, proxy, false)?
        .iter()
        .find(|table| table.syntax == requested_syntax)
        .ok_or(UNSUPPORTED_SYNTAX)?
        .procedure(memory, stub, number, false)
}

pub(super) fn proxy_mes_procedure(
    memory: &GuestMemory,
    proxy: u64,
    number: u32,
    requested_syntax: Syntax,
) -> Result<Procedure, u32> {
    if number >= MAX_PROCEDURES {
        return Err(PROCNUM_OUT_OF_RANGE);
    }
    let stub = u64_at(memory, proxy, 0)?;
    tables(memory, proxy, false)?
        .iter()
        .find(|table| table.syntax == requested_syntax)
        .ok_or(UNSUPPORTED_SYNTAX)?
        .procedure(memory, stub, number, true)
}

pub(super) fn server_from_message(
    memory: &GuestMemory,
    server_interface: u64,
    requested_syntax: Syntax,
    number: u32,
) -> Result<(Procedure, u64), u32> {
    if server_interface == 0 || u32_at(memory, server_interface, 0)? < 96 {
        return Err(UNKNOWN_INTERFACE);
    }
    let interface = interface_id(memory, server_interface)?;
    let dispatch = u64_at(memory, server_interface, 48)?;
    if dispatch == 0 || number >= u32_at(memory, dispatch, 0)? || number >= MAX_PROCEDURES {
        return Err(PROCNUM_OUT_OF_RANGE);
    }
    let info = u64_at(memory, server_interface, 80)?;
    if info == 0 {
        return Err(BAD_STUB);
    }
    let stub = u64_at(memory, info, 0)?;
    let routines = u64_at(memory, info, 8)?;
    if routines == 0 {
        return Err(BAD_STUB);
    }
    let procedure = tables(memory, info, true)?
        .iter()
        .find(|t| t.syntax == requested_syntax)
        .ok_or(UNSUPPORTED_SYNTAX)?
        .procedure(memory, stub, number, false)?;
    if procedure.interface != interface {
        return Err(BAD_STUB);
    }
    let routine = u64_at(memory, routines, u64::from(number) * 8)?;
    if routine == 0 {
        return Err(PROCNUM_OUT_OF_RANGE);
    }
    Ok((procedure, routine))
}

pub(super) fn server_procedure(
    memory: &GuestMemory,
    server_interface: u64,
    requested: &Procedure,
) -> Result<(Procedure, u64), u32> {
    let offered = interface_id(memory, server_interface)?;
    let required = requested.interface;
    // DCE interface compatibility requires the same UUID and major version.
    // The server can advertise a later minor version.
    if offered[..18] != required[..18]
        || u16::from_le_bytes([offered[18], offered[19]])
            < u16::from_le_bytes([required[18], required[19]])
    {
        return Err(UNKNOWN_INTERFACE);
    }
    let (procedure, routine) =
        server_from_message(memory, server_interface, requested.syntax, requested.number)?;
    if procedure.slots != requested.slots
        || procedure.params != requested.params
        || procedure.binding != requested.binding
    {
        return Err(BAD_STUB);
    }
    Ok((procedure, routine))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryPermissions;

    const BASE: u64 = 0x1000;
    const STUB: u64 = BASE;
    const INTERFACE: u64 = BASE + 0x100;
    const PROC20: u64 = BASE + 0x200;
    const PROC64: u64 = BASE + 0x300;
    const TYPES64: u64 = BASE + 0x400;
    const OFFSETS20: u64 = BASE + 0x500;
    const OFFSETS64: u64 = BASE + 0x508;
    const SYNTAXES: u64 = BASE + 0x600;
    const PROXY: u64 = BASE + 0x700;
    const SERVER: u64 = BASE + 0x800;
    const DISPATCH: u64 = BASE + 0x900;
    const ROUTINES: u64 = BASE + 0x910;

    fn metadata() -> GuestMemory {
        let mut memory = GuestMemory::new();
        memory
            .map_region(BASE, 4096, MemoryPermissions::READ_WRITE)
            .unwrap();
        memory.write_u64(STUB, INTERFACE).unwrap();
        memory.write_u32(INTERFACE, 96).unwrap();
        memory.write_bytes(INTERFACE + 4, &[0x4a; 20]).unwrap();
        memory.write_u64(INTERFACE + 48, DISPATCH).unwrap();
        memory.write_u64(INTERFACE + 80, SERVER).unwrap();
        memory.write_u32(DISPATCH, 1).unwrap();
        memory.write_u64(ROUTINES, 0x8000).unwrap();
        memory
            .write_bytes(
                PROC20,
                &[
                    0, 0x40, 0, 0, 24, 0, // explicit binding, opnum 0, three slots
                    0x32, 0, 0, 0, // primitive binding in slot 0
                    0, 0, 0, 0, 4, 2, // return value, two wire parameters
                    0x48, 0, 8, 0, 8, 0, // FC_LONG, input
                    0x70, 0, 16, 0, 11, 0, // FC_HYPER, return
                ],
            )
            .unwrap();
        memory.write_u32(PROC64, 0x80040).unwrap();
        memory.write_u32(PROC64 + 4, 24).unwrap();
        memory.write_u16(PROC64 + 20, 2).unwrap();
        memory.write_u16(PROC64 + 22, 8).unwrap();
        memory.write_u8(PROC64 + 24, 0x72).unwrap();
        memory.write_u8(TYPES64, 5).unwrap(); // FC64_INT32
        memory.write_u8(TYPES64 + 1, 7).unwrap(); // FC64_INT64
        for (index, flags, offset) in [(0, 0x48, 8), (1, 0x70, 16)] {
            let record = PROC64 + 32 + index * 16;
            memory.write_u64(record, TYPES64 + index).unwrap();
            memory.write_u16(record + 8, flags).unwrap();
            memory.write_u32(record + 12, offset).unwrap();
        }
        memory.write_u64(OFFSETS64, PROC64).unwrap();
        memory.write_bytes(SYNTAXES, &NDR20_ID).unwrap();
        memory.write_u64(SYNTAXES + 32, PROC20).unwrap();
        memory.write_u64(SYNTAXES + 40, OFFSETS20).unwrap();
        memory.write_bytes(SYNTAXES + 80, &NDR64_ID).unwrap();
        memory.write_u64(SYNTAXES + 120, OFFSETS64).unwrap();
        memory.write_u64(PROXY, STUB).unwrap();
        memory.write_u64(PROXY + 32, 2).unwrap();
        memory.write_u64(PROXY + 40, SYNTAXES).unwrap();
        memory.write_u64(SERVER, STUB).unwrap();
        memory.write_u64(SERVER + 8, ROUTINES).unwrap();
        memory.write_u64(SERVER + 48, 2).unwrap();
        memory.write_u64(SERVER + 56, SYNTAXES).unwrap();
        memory
    }

    #[test]
    fn dual_syntax_selects_ndr64_and_matches_server_metadata() {
        let memory = metadata();
        let classic = parse20(&memory, STUB, PROC20).unwrap();
        assert_eq!(classic.syntax, Syntax::Ndr20);
        let selected = proxy_procedure(&memory, PROXY, 0).unwrap();
        assert_eq!(selected.syntax, Syntax::Ndr64);
        assert_eq!(
            proxy_procedure_for_syntax(&memory, PROXY, 0, Syntax::Ndr20)
                .unwrap()
                .params,
            classic.params,
        );

        assert_eq!(selected.params, classic.params);
        assert_eq!(
            selected.binding,
            BindingSource::Explicit {
                slot: 0,
                indirect: false,
                context: false,
            }
        );
        assert_eq!(selected.slots, 3);
        assert_eq!(
            server_procedure(&memory, INTERFACE, &selected).unwrap().1,
            0x8000
        );
        assert_eq!(
            server_from_message(&memory, INTERFACE, Syntax::Ndr20, 1).unwrap_err(),
            PROCNUM_OUT_OF_RANGE
        );
    }

    #[test]
    fn refuses_unaddressable_outputs_and_floating_register_arguments() {
        assert_eq!(
            parameter(Type::Scalar(Scalar::Long), 0x90, 0).unwrap_err(),
            BAD_STUB,
        );
        assert_eq!(
            parameter(Type::Scalar(Scalar::Double), 0x48, 0).unwrap_err(),
            BAD_STUB,
        );
        let addressed = parameter(Type::Scalar(Scalar::Double), 0x158, 0).unwrap();
        assert!(addressed.by_ref && addressed.input && addressed.output);
    }

    #[test]
    fn malformed_descriptors_reject_out_of_frame_slots_and_duplicate_syntax() {
        let mut memory = metadata();
        memory.write_u32(PROC64 + 44, 24).unwrap();
        assert_eq!(parse64(&memory, STUB, PROC64).unwrap_err(), BAD_STUB);
        memory.write_bytes(SYNTAXES + 80, &NDR20_ID).unwrap();
        assert_eq!(proxy_procedure(&memory, PROXY, 0).unwrap_err(), BAD_STUB);
    }
}
