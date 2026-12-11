// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest serialization handles. Incremental I/O and stub allocations run as
//! resumable Win64 callbacks, without holding a service-state lock.

use super::{
    invoke::response_root,
    marshal::{
        BAD_STUB, DecodePlan, GuestFormat, NO_MEMORY, graph_correlation_variable, parse_type20,
        read_correlation_variable, read_graph, read_graph_with_frame, validate_plans,
        validate_with_top_level,
    },
    procedure::{self, BindingSource, Parameter, Procedure},
};
use crate::cpu::ExitReason;
use crate::imports::{CallbackStart, CallbackStep, CallbackTask, Win64Args};
use crate::memory::{GuestMemory, PROCESS_HEAP};
use crate::services::ServicesState;
use std::collections::BTreeMap;
use std::sync::Arc;
use xenora_rpc::{
    mes::{self, PROCEDURE_HEADER_SIZE, ProcedureIdentity},
    ndr::{self, Endian, Error, Graph, Syntax, Type, Value},
    ndr64,
};

const INVALID_ARG: u32 = 87;
const INVALID_HANDLE: u32 = 6;
const INVALID_BUFFER: u32 = 1784;
const UNSUPPORTED_SYNTAX: u32 = 1730;
const UNKNOWN_IF: u32 = 1717;
const PROCNUM_RANGE: u32 = 1745;
const NULL_REF: u32 = 1780;
const MAX_BYTES: usize = 1 << 20;
const MAX_HANDLES: usize = 128;

#[derive(Clone)]
enum Style {
    Fixed {
        buffer: u64,
        capacity: usize,
        size_out: u64,
    },
    Dynamic {
        buffer_out: u64,
        size_out: u64,
        previous: u64,
    },
    Incremental {
        user: u64,
        alloc: u64,
        write: u64,
        read: u64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StreamKind {
    Type,
    Procedure,
}

#[derive(Clone)]
struct Handle {
    style: Style,
    encode: bool,
    syntax: Syntax,
    data: Vec<u8>,
    cursor: usize,
    busy: bool,
    failed: bool,
    kind: Option<StreamKind>,
    last_proc: Option<ProcedureIdentity>,
}

#[derive(Default)]
pub(crate) struct MesState {
    handles: BTreeMap<u64, Handle>,
    next: u64,
}

fn fault(status: u32) -> ExitReason {
    ExitReason::ServiceRaised(status)
}

fn mem<T>(value: Result<T, crate::memory::MemoryError>) -> Result<T, u32> {
    value.map_err(|_| INVALID_BUFFER)
}

fn read(memory: &GuestMemory, address: u64, len: usize) -> Result<Vec<u8>, u32> {
    if len > MAX_BYTES {
        return Err(INVALID_BUFFER);
    }
    let mut bytes = vec![0; len];
    mem(memory.read_bytes(address, &mut bytes))?;
    Ok(bytes)
}

fn add(address: u64, offset: usize) -> Result<u64, u32> {
    address.checked_add(offset as u64).ok_or(INVALID_BUFFER)
}

fn mode(op: u64) -> Result<(bool, Syntax), u32> {
    match op {
        0 => Ok((true, Syntax::Ndr20)),
        1 => Ok((false, Syntax::Ndr20)),
        2 => Ok((true, Syntax::Ndr64)),
        _ => Err(INVALID_ARG),
    }
}

fn fixed(buffer: u64, capacity: u64, size_out: u64) -> Result<Style, u32> {
    let capacity = usize::try_from(capacity).map_err(|_| INVALID_BUFFER)?;
    if buffer == 0
        || !buffer.is_multiple_of(8)
        || capacity == 0
        || !capacity.is_multiple_of(8)
        || capacity > MAX_BYTES
    {
        return Err(INVALID_BUFFER);
    }
    Ok(Style::Fixed {
        buffer,
        capacity,
        size_out,
    })
}

fn dynamic(buffer_out: u64, size_out: u64) -> Result<Style, u32> {
    if buffer_out == 0 || size_out == 0 {
        return Err(INVALID_ARG);
    }
    Ok(Style::Dynamic {
        buffer_out,
        size_out,
        previous: 0,
    })
}

fn incremental(user: u64, alloc: u64, write: u64, read: u64, encode: bool) -> Result<Style, u32> {
    if (encode && (alloc == 0 || write == 0)) || (!encode && read == 0) {
        return Err(INVALID_ARG);
    }
    Ok(Style::Incremental {
        user,
        alloc,
        write,
        read,
    })
}

fn initialize(
    memory: &mut GuestMemory,
    style: &Style,
    encode: bool,
    syntax: Syntax,
) -> Result<(), u32> {
    match style {
        Style::Fixed {
            buffer, capacity, ..
        } => {
            if syntax == Syntax::Ndr64
                && (!buffer.is_multiple_of(16) || !capacity.is_multiple_of(16))
            {
                return Err(INVALID_BUFFER);
            }
            if !(if encode {
                memory.can_write(*buffer, *capacity)
            } else {
                memory.can_read(*buffer, *capacity)
            }) {
                return Err(INVALID_BUFFER);
            }
        }
        Style::Dynamic {
            buffer_out,
            size_out,
            ..
        } if !memory.can_write(*buffer_out, 8) || !memory.can_write(*size_out, 4) => {
            return Err(INVALID_BUFFER);
        }
        _ => {}
    }

    match style {
        Style::Fixed { size_out, .. } if *size_out != 0 => mem(memory.write_u32(*size_out, 0)),
        Style::Dynamic {
            buffer_out,
            size_out,
            ..
        } => {
            mem(memory.write_u64(*buffer_out, 0))?;
            mem(memory.write_u32(*size_out, 0))
        }
        _ => Ok(()),
    }
}

impl MesState {
    fn create(
        &mut self,
        memory: &mut GuestMemory,
        style: Style,
        encode: bool,
        out: u64,
    ) -> Result<u64, u32> {
        if out == 0 || !memory.can_write(out, 8) {
            return Err(INVALID_ARG);
        }
        if self.handles.len() >= MAX_HANDLES {
            return Err(NO_MEMORY);
        }
        self.next = self.next.checked_add(1).ok_or(NO_MEMORY)?;
        let id = 0x4d45_5300_0000u64
            .checked_add(self.next)
            .ok_or(NO_MEMORY)?;
        initialize(memory, &style, encode, Syntax::Ndr20)?;
        mem(memory.write_u64(out, id))?;
        self.handles.insert(
            id,
            Handle {
                style,
                encode,
                syntax: Syntax::Ndr20,
                data: Vec::new(),
                cursor: 0,
                busy: false,
                failed: false,
                kind: None,
                last_proc: None,
            },
        );
        Ok(0)
    }
    fn get(&self, id: u64) -> Result<&Handle, u32> {
        self.handles
            .get(&id)
            .filter(|h| !h.busy)
            .ok_or(INVALID_HANDLE)
    }
    fn replace(
        &mut self,
        memory: &mut GuestMemory,
        id: u64,
        style: Style,
        encode: bool,
        syntax: Syntax,
    ) -> Result<u64, u32> {
        self.get(id)?;
        initialize(memory, &style, encode, syntax)?;
        self.handles.insert(
            id,
            Handle {
                style,
                encode,
                syntax,
                data: Vec::new(),
                cursor: 0,
                busy: false,
                failed: false,
                kind: None,
                last_proc: None,
            },
        );
        Ok(0)
    }
}

struct Object {
    syntax: Syntax,
    ty: Type,
    address: u64,
    alloc: u64,
    free: u64,
    interface_id: Option<[u8; 20]>,
}

fn stub_callbacks(memory: &GuestMemory, stub: u64) -> Result<(u64, u64), u32> {
    Ok((
        mem(memory.read_u64(add(stub, 8)?))?,
        mem(memory.read_u64(add(stub, 16)?))?,
    ))
}

fn scalar(size: u64) -> Result<Type, u32> {
    use ndr::Scalar::*;
    Ok(Type::Scalar(match size as u16 {
        1 => Byte,
        2 => UShort,
        4 => ULong,
        8 => Hyper,
        _ => return Err(BAD_STUB),
    }))
}

fn syntax_info(memory: &GuestMemory, proxy: u64, syntax: Syntax) -> Result<(usize, u64, u64), u32> {
    let count = mem(memory.read_u64(add(proxy, 32)?))?;
    let table = mem(memory.read_u64(add(proxy, 40)?))?;
    if count > 16 || count == 0 || table == 0 {
        return Err(BAD_STUB);
    }
    let want = match syntax {
        Syntax::Ndr20 => [
            0x04, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11, 0x9f, 0xe8, 0x08, 0x00, 0x2b, 0x10,
            0x48, 0x60,
        ],
        Syntax::Ndr64 => [
            0x33, 0x05, 0x71, 0x71, 0xba, 0xbe, 0x37, 0x49, 0x83, 0x19, 0xb5, 0xdb, 0xef, 0x9c,
            0xcc, 0x36,
        ],
    };
    for index in 0..count as usize {
        let entry = add(table, index * 80)?;
        if read(memory, entry, 16)? == want
            && mem(memory.read_u32(add(entry, 16)?))? == if syntax == Syntax::Ndr20 { 2 } else { 1 }
        {
            return Ok((
                index,
                mem(memory.read_u64(add(entry, 48)?))?,
                mem(memory.read_u64(proxy))?,
            ));
        }
    }
    Err(UNSUPPORTED_SYNTAX)
}

fn object(symbol: &str, memory: &GuestMemory, args: &[u64], syntax: Syntax) -> Result<Object, u32> {
    let (ty, address, stub) = if symbol.contains("SimpleType") {
        if symbol.ends_with("Encode") {
            (scalar(args[3])?, args[2], args[1])
        } else {
            (scalar(args[2])?, args[1], 0)
        }
    } else if symbol.ends_with('2') {
        if syntax != Syntax::Ndr20 {
            return Err(UNSUPPORTED_SYNTAX);
        }
        let robust = mem(memory.read_u32(add(args[1], 4)?))? & 1 != 0;
        (
            parse_type20(memory, args[2], args[3], robust)?,
            args[4],
            args[2],
        )
    } else if symbol.ends_with('3') {
        if args[4] > 4096 {
            return Err(BAD_STUB);
        }
        let (index, type_string, stub) = syntax_info(memory, args[2], syntax)?;
        let offsets = mem(memory.read_u64(add(args[3], index * 8)?))?;
        let format = match syntax {
            Syntax::Ndr20 => add(
                type_string,
                mem(memory.read_u32(add(offsets, args[4] as usize * 4)?))? as usize,
            )?,
            Syntax::Ndr64 => mem(memory.read_u64(add(offsets, args[4] as usize * 8)?))?,
        };
        let ty = match syntax {
            Syntax::Ndr20 => parse_type20(
                memory,
                stub,
                format,
                mem(memory.read_u32(add(args[1], 4)?))? & 1 != 0,
            )?,
            Syntax::Ndr64 => {
                ndr64::parse_ndr64(&GuestFormat(memory), format).map_err(|_| BAD_STUB)?
            }
        };
        (ty, args[5], stub)
    } else {
        return Err(BAD_STUB);
    };
    let (alloc, free) = if stub != 0 {
        stub_callbacks(memory, stub)?
    } else {
        (0, 0)
    };
    let interface_id = if syntax == Syntax::Ndr64 && stub != 0 {
        let interface = mem(memory.read_u64(stub))?;
        if interface == 0 {
            None
        } else {
            let length = mem(memory.read_u32(interface))?;
            if length < 24 {
                return Err(BAD_STUB);
            }
            Some(
                read(memory, add(interface, 4)?, 20)?
                    .try_into()
                    .map_err(|_| BAD_STUB)?,
            )
        }
    } else {
        None
    };
    Ok(Object {
        syntax,
        ty,
        address,
        alloc,
        free,
        interface_id,
    })
}

fn alignment(syntax: Syntax) -> usize {
    if syntax == Syntax::Ndr64 { 16 } else { 8 }
}

fn header(syntax: Syntax) -> usize {
    match syntax {
        Syntax::Ndr20 => 8,
        Syntax::Ndr64 => 64,
    }
}

fn encode_object(memory: &GuestMemory, object: &Object) -> Result<Vec<u8>, u32> {
    let graph = read_graph(memory, &object.ty, object.address)?;
    let mut bytes =
        mes::encode(object.syntax, Endian::Little, &object.ty, &graph).map_err(|_| BAD_STUB)?;
    if let Some(interface) = object.interface_id {
        bytes
            .get_mut(44..64)
            .ok_or(BAD_STUB)?
            .copy_from_slice(&interface);
    }
    Ok(bytes)
}

fn encode_fragment(memory: &GuestMemory, handle: &Handle, object: &Object) -> Result<Vec<u8>, u32> {
    let mut data = encode_object(memory, object)?;
    if handle.cursor != 0 {
        let size = header(object.syntax);
        if data.len() < size {
            return Err(BAD_STUB);
        }
        data.drain(..size);
    }
    Ok(data)
}

fn available_decode(memory: &GuestMemory, handle: &Handle) -> Result<Vec<u8>, u32> {
    match handle.style {
        Style::Fixed {
            buffer, capacity, ..
        } => read(memory, buffer, capacity),
        Style::Incremental { .. } => Ok(handle.data.clone()),
        Style::Dynamic { .. } => Err(INVALID_ARG),
    }
}

fn decode_syntax(memory: &GuestMemory, handle: &Handle) -> Result<Syntax, u32> {
    let bytes = available_decode(memory, handle)?;
    match bytes.first() {
        Some(1) => Ok(Syntax::Ndr20),
        Some(2) => Ok(Syntax::Ndr64),
        _ => Err(INVALID_BUFFER),
    }
}

fn remaining_bytes(handle: &Handle, object: &Object) -> Result<usize, u32> {
    let common = header(object.syntax);
    let private = mes::header_size_for(object.syntax, &object.ty) - common;
    let align = alignment(object.syntax);
    let prefix = if handle.cursor == 0 {
        common + private
    } else {
        private
    };
    let tail = handle.data.get(handle.cursor..).ok_or(INVALID_BUFFER)?;
    if tail.len() < prefix {
        return Ok(prefix - tail.len());
    }
    let common_data = handle.data.get(..common).ok_or(INVALID_BUFFER)?;
    if private == 0 {
        return Ok((prefix + align).saturating_sub(tail.len()));
    }
    let endian = Endian::from_drep(u32::from(common_data[1])).map_err(|_| BAD_STUB)?;
    let length_offset = prefix - private;
    let length_bytes: [u8; 4] = tail
        .get(length_offset..length_offset + 4)
        .ok_or(INVALID_BUFFER)?
        .try_into()
        .map_err(|_| BAD_STUB)?;
    let length = match endian {
        Endian::Little => u32::from_le_bytes(length_bytes),
        Endian::Big => u32::from_be_bytes(length_bytes),
    } as usize;
    if !length.is_multiple_of(align) {
        return Err(BAD_STUB);
    }
    let total = prefix.checked_add(length).ok_or(INVALID_BUFFER)?;
    if total > MAX_BYTES || handle.cursor.checked_add(total).ok_or(INVALID_BUFFER)? > MAX_BYTES {
        return Err(INVALID_BUFFER);
    }
    Ok(total.saturating_sub(tail.len()))
}

fn decode_object(
    memory: &GuestMemory,
    handle: &Handle,
    object: &Object,
) -> Result<(DecodePlan, usize), u32> {
    let data = available_decode(memory, handle)?;
    let tail = data.get(handle.cursor..).ok_or(INVALID_BUFFER)?;
    let (graph, consumed) = if handle.cursor == 0 {
        mes::decode(object.syntax, &object.ty, tail).map_err(|_| BAD_STUB)?
    } else {
        let size = header(object.syntax);
        let mut bytes = data.get(..size).ok_or(INVALID_BUFFER)?.to_vec();
        bytes.extend_from_slice(tail);
        let (graph, consumed) =
            mes::decode(object.syntax, &object.ty, &bytes).map_err(|_| BAD_STUB)?;
        (graph, consumed.checked_sub(size).ok_or(BAD_STUB)?)
    };
    Ok((
        DecodePlan::new(&object.ty, &graph, object.address)?,
        consumed,
    ))
}

fn classify_prefix(data: &[u8]) -> Result<StreamKind, u32> {
    let prefix = data.get(..4).ok_or(UNKNOWN_IF)?;
    match prefix {
        [1, 0 | 0x10, 8, 0] | [2, 0x10, 64, 0] => Ok(StreamKind::Type),
        [1, 0 | 1, 0, 0] => Ok(StreamKind::Procedure),
        _ => Err(UNKNOWN_IF),
    }
}

fn current_record(memory: &GuestMemory, handle: &Handle) -> Result<Vec<u8>, u32> {
    let bytes = available_decode(memory, handle)?;
    Ok(bytes.get(handle.cursor..).ok_or(INVALID_BUFFER)?.to_vec())
}

fn header_status(error: Error) -> u32 {
    match error {
        Error::Unsupported => UNSUPPORTED_SYNTAX,
        Error::Truncated => UNKNOWN_IF,
        _ => BAD_STUB,
    }
}

fn identity_out(
    memory: &mut GuestMemory,
    identity: ProcedureIdentity,
    interface: u64,
    number: u64,
) -> Result<(), u32> {
    if interface == 0
        || number == 0
        || !memory.can_write(interface, 20)
        || !memory.can_write(number, 4)
    {
        return Err(INVALID_ARG);
    }
    let interface_end = add(interface, 20)?;
    let number_end = add(number, 4)?;
    if number < interface_end && interface < number_end {
        return Err(INVALID_ARG);
    }
    mem(memory.write_bytes(interface, &identity.interface))?;
    mem(memory.write_u32(number, identity.number))
}

fn inquiry_direct(
    memory: &mut GuestMemory,
    handle: &Handle,
    interface: u64,
    number: u64,
) -> Result<u64, u32> {
    if interface == 0
        || number == 0
        || !memory.can_write(interface, 20)
        || !memory.can_write(number, 4)
    {
        return Err(INVALID_ARG);
    }
    if handle.failed {
        return Err(INVALID_HANDLE);
    }
    let identity = if handle.encode {
        handle.last_proc.ok_or(UNKNOWN_IF)?
    } else {
        let bytes = current_record(memory, handle)?;
        if handle.kind == Some(StreamKind::Type) || classify_prefix(&bytes)? == StreamKind::Type {
            return Err(UNKNOWN_IF);
        }
        mes::read_procedure_header(&bytes).map_err(header_status)?
    };
    identity_out(memory, identity, interface, number)?;
    Ok(0)
}

fn direct_impl(
    symbol: &str,
    state: &ServicesState,
    memory: &mut GuestMemory,
    args: &[u64],
) -> Result<u64, u32> {
    let mut state = state.rpc_mes.lock().expect("MES handles");
    match symbol {
        "MesEncodeIncrementalHandleCreate" => state.create(
            memory,
            incremental(args[0], args[1], args[2], 0, true)?,
            true,
            args[3],
        ),
        "MesDecodeIncrementalHandleCreate" => state.create(
            memory,
            incremental(args[0], 0, 0, args[1], false)?,
            false,
            args[2],
        ),
        "MesEncodeFixedBufferHandleCreate" => {
            if args[2] == 0 {
                return Err(INVALID_ARG);
            }
            state.create(memory, fixed(args[0], args[1], args[2])?, true, args[3])
        }
        "MesDecodeBufferHandleCreate" => {
            state.create(memory, fixed(args[0], args[1], 0)?, false, args[2])
        }
        "MesEncodeDynBufferHandleCreate" => {
            state.create(memory, dynamic(args[0], args[1])?, true, args[2])
        }
        "MesHandleFree" => {
            state.get(args[0])?;
            state.handles.remove(&args[0]);
            Ok(0)
        }
        "MesIncrementalHandleReset" => {
            let handle = state.get(args[0])?;
            let Style::Incremental {
                user,
                alloc,
                write,
                read,
            } = handle.style
            else {
                return Err(INVALID_ARG);
            };
            let (encode, syntax) = mode(args[5])?;
            let old_or = |index: usize, old: u64| if args[index] != 0 { args[index] } else { old };
            let style = incremental(
                old_or(1, user),
                old_or(2, alloc),
                old_or(3, write),
                old_or(4, read),
                encode,
            )?;
            state.replace(memory, args[0], style, encode, syntax)
        }
        "MesBufferHandleReset" => {
            let (encode, syntax) = mode(args[2])?;
            let handle = state.get(args[0])?;
            if matches!(handle.style, Style::Incremental { .. }) || (encode && args[5] == 0) {
                return Err(INVALID_ARG);
            }
            let style = match args[1] {
                1 => fixed(
                    mem(memory.read_u64(args[3]))?,
                    args[4],
                    if encode { args[5] } else { 0 },
                )?,
                2 if encode => dynamic(args[3], args[5])?,
                _ => return Err(INVALID_ARG),
            };
            state.replace(memory, args[0], style, encode, syntax)
        }
        "MesInqProcEncodingId" => inquiry_direct(memory, state.get(args[0])?, args[1], args[2]),
        "NdrMesSimpleTypeAlignSize" => {
            let handle = state.get(args[0])?;
            if handle.failed {
                return Err(INVALID_HANDLE);
            }
            if handle.kind == Some(StreamKind::Procedure) {
                return Err(INVALID_ARG);
            }
            if handle.syntax != Syntax::Ndr20 {
                return Err(UNSUPPORTED_SYNTAX);
            }
            Ok(if handle.cursor == 0 { 16 } else { 8 })
        }
        "NdrMesTypeAlignSize2" | "NdrMesTypeAlignSize3" => {
            let handle = state.get(args[0])?;
            if !handle.encode || handle.failed || handle.kind == Some(StreamKind::Procedure) {
                return Err(INVALID_ARG);
            }
            let obj = object(symbol, memory, args, handle.syntax)?;
            Ok(encode_fragment(memory, handle, &obj)?.len() as u64)
        }
        _ => Err(BAD_STUB),
    }
}

pub(super) fn direct(
    symbol: &str,
    state: &ServicesState,
    memory: &mut GuestMemory,
    args: &[u64],
) -> Result<u64, ExitReason> {
    match direct_impl(symbol, state, memory, args) {
        Ok(value) => Ok(value),
        Err(status) if symbol.starts_with("Mes") => Ok(u64::from(status)),
        Err(status) => Err(fault(status)),
    }
}

struct Pending {
    state: Arc<ServicesState>,
    id: u64,
    handle: Handle,
    committed: bool,
    stream_touched: bool,
}

impl Pending {
    fn new(state: &Arc<ServicesState>, id: u64) -> Result<Self, u32> {
        let mut mes = state.rpc_mes.lock().expect("MES handles");
        let mut handle = mes.get(id)?.clone();
        if handle.failed {
            return Err(INVALID_HANDLE);
        }
        handle.busy = true;
        mes.handles.get_mut(&id).ok_or(INVALID_HANDLE)?.busy = true;
        Ok(Self {
            state: Arc::clone(state),
            id,
            handle,
            committed: false,
            stream_touched: false,
        })
    }
    fn commit(&mut self) {
        self.committed = true;
        self.handle.busy = false;
        self.state
            .rpc_mes
            .lock()
            .expect("MES handles")
            .handles
            .insert(self.id, self.handle.clone());
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        if let Some(handle) = self
            .state
            .rpc_mes
            .lock()
            .expect("MES handles")
            .handles
            .get_mut(&self.id)
        {
            handle.busy = false;
            handle.failed |= self.stream_touched;
        }
    }
}

enum Request {
    Type { symbol: String, args: Vec<u64> },
    Procedure { v3: bool, args: Win64Args },
    Inquiry { interface: u64, number: u64 },
}

enum Stage {
    AllocateBuffer,
    WriteBuffer(usize),
    DynamicAllocate,
    DynamicFree,
    ReadBuffer(usize),
    Cleanup(u32),
    AllocateObject,
}

struct Task {
    pending: Pending,
    request: Request,
    stage: Stage,
    object: Option<Object>,
    procedure: Option<Procedure>,
    frame: Option<u64>,
    allocate: u64,
    free: u64,
    plans: Vec<DecodePlan>,
    plan_index: usize,
    allocation_bytes: usize,
    consumed: usize,
    return_value: u64,
    encode_data: Vec<u8>,
    scratch: u64,
    attempts: usize,
    allocations: Vec<u64>,
}

fn parameters(proc: &Procedure, encode: bool) -> impl Iterator<Item = &Parameter> {
    proc.params.iter().filter(move |p| {
        if encode {
            p.input && !p.returns
        } else {
            p.output || p.returns
        }
    })
}

fn slot(frame: u64, index: usize) -> Result<u64, u32> {
    add(frame, index.checked_mul(8).ok_or(BAD_STUB)?)
}

fn object_address(memory: &GuestMemory, param: &Parameter, frame: u64) -> Result<u64, u32> {
    let address = slot(frame, param.slot)?;
    if param.by_ref {
        let ptr = mem(memory.read_u64(address))?;
        if ptr == 0 {
            return Err(NULL_REF);
        }
        Ok(ptr)
    } else {
        Ok(address)
    }
}

fn encode_procedure_args(
    memory: &GuestMemory,
    procedure: &Procedure,
    frame: u64,
) -> Result<Vec<(Type, Graph)>, u32> {
    parameters(procedure, true)
        .map(|param| {
            let graph = read_graph_with_frame(
                memory,
                &param.ty,
                object_address(memory, param, frame)?,
                frame,
            )?;
            Ok((param.ty.clone(), graph))
        })
        .collect()
}

fn compare_identity(identity: ProcedureIdentity, proc: &Procedure) -> Result<(), u32> {
    if identity.syntax != proc.syntax {
        return Err(UNSUPPORTED_SYNTAX);
    }
    if identity.interface != proc.interface {
        return Err(UNKNOWN_IF);
    }
    if identity.number != proc.number {
        return Err(PROCNUM_RANGE);
    }
    Ok(())
}

fn decode_procedure_plans(
    memory: &GuestMemory,
    procedure: &Procedure,
    frame: u64,
    graphs: &[Graph],
    return_pointer: u64,
) -> Result<(Vec<DecodePlan>, u64), u32> {
    let params: Vec<_> = parameters(procedure, false).collect();
    if params.len() != graphs.len() {
        return Err(BAD_STUB);
    }
    let top_level = |scalar: ndr::Scalar, offset: i32, deref: bool| {
        let relative = usize::try_from(offset).map_err(|_| Error::InvalidFormat)?;
        let index = relative / 8;
        if index >= procedure.slots {
            return Err(Error::InvalidFormat);
        }
        if let Some((param, graph)) = params
            .iter()
            .zip(graphs)
            .find(|(param, _)| param.slot == index)
        {
            if param.by_ref {
                if !deref || !relative.is_multiple_of(8) {
                    return Err(Error::TypeMismatch);
                }
                graph_correlation_variable(&param.ty, graph, 0, scalar, false)
            } else {
                graph_correlation_variable(&param.ty, graph, relative % 8, scalar, deref)
            }
        } else {
            read_correlation_variable(memory, frame, scalar, offset, deref)
        }
    };
    let mut plans = Vec::new();
    let mut return_value = 0;
    for (param, graph) in params.iter().copied().zip(graphs) {
        validate_with_top_level(&param.ty, graph, &top_level)?;
        if param.returns {
            let Value::Scalar(bits) = graph.root else {
                return Err(BAD_STUB);
            };
            return_value = bits;
            if return_pointer != 0 {
                plans.push(DecodePlan::new(&param.ty, graph, return_pointer)?);
            }
        } else if let Some(plan) = response_root(param, memory, frame, graph)? {
            plans.push(plan);
        }
    }
    Ok((plans, return_value))
}

impl Task {
    fn new(
        state: &Arc<ServicesState>,
        id: u64,
        scratch: u64,
        request: Request,
    ) -> Result<Self, u32> {
        Ok(Self {
            pending: Pending::new(state, id)?,
            request,
            stage: Stage::ReadBuffer(0),
            object: None,
            procedure: None,
            frame: None,
            allocate: 0,
            free: 0,
            plans: Vec::new(),
            plan_index: 0,
            allocation_bytes: 0,
            consumed: 0,
            return_value: 0,
            encode_data: Vec::new(),
            scratch,
            attempts: 0,
            allocations: Vec::new(),
        })
    }

    fn call(entry: u64, args: [u64; 4]) -> Result<CallbackStep, u32> {
        if entry == 0 {
            return Err(BAD_STUB);
        }
        Ok(CallbackStep::Call { entry, args })
    }

    fn release_frame(&mut self, memory: &mut GuestMemory) {
        if let Some(frame) = self.frame.take() {
            memory.release_heap_allocation(PROCESS_HEAP, frame);
        }
    }

    fn finish(&mut self, memory: &mut GuestMemory, value: u64) -> Result<CallbackStep, u32> {
        self.release_frame(memory);
        self.allocations.clear();
        self.pending.commit();
        Ok(CallbackStep::Return(value))
    }

    fn alignment(&self) -> usize {
        if matches!(self.request, Request::Type { .. }) {
            alignment(self.pending.handle.syntax)
        } else {
            8
        }
    }

    fn set_kind(&mut self, kind: StreamKind) -> Result<(), u32> {
        if self
            .pending
            .handle
            .kind
            .is_some_and(|current| current != kind)
        {
            return Err(INVALID_ARG);
        }
        self.pending.handle.kind = Some(kind);
        Ok(())
    }

    fn start(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, u32> {
        match self.request {
            Request::Type { .. } => self.start_type(memory),
            Request::Procedure { .. } => self.start_procedure(memory),
            Request::Inquiry { .. } => self.inquire(memory),
        }
    }

    fn start_type(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, u32> {
        self.set_kind(StreamKind::Type)?;
        if self.object.is_some() {
            return self.decode_type(memory);
        }
        if !self.pending.handle.encode
            && matches!(self.pending.handle.style, Style::Incremental { .. })
            && self.pending.handle.data.is_empty()
        {
            return self.request_read(memory, 16);
        }
        let syntax = if self.pending.handle.encode {
            self.pending.handle.syntax
        } else {
            let bytes = available_decode(memory, &self.pending.handle)?;
            if classify_prefix(&bytes)? != StreamKind::Type {
                return Err(BAD_STUB);
            }
            decode_syntax(memory, &self.pending.handle)?
        };
        self.pending.handle.syntax = syntax;
        if let Style::Fixed {
            buffer, capacity, ..
        } = self.pending.handle.style
        {
            let align = self.alignment();
            if !buffer.is_multiple_of(align as u64) || !capacity.is_multiple_of(align) {
                return Err(INVALID_BUFFER);
            }
        }
        let Request::Type { symbol, args } = &self.request else {
            return Err(BAD_STUB);
        };
        let object = object(symbol, memory, args, syntax)?;
        self.allocate = object.alloc;
        self.free = object.free;
        self.object = Some(object);
        if self.pending.handle.encode {
            self.encode_data = encode_fragment(
                memory,
                &self.pending.handle,
                self.object.as_ref().ok_or(BAD_STUB)?,
            )?;
            self.encode_next(memory)
        } else {
            self.decode_type(memory)
        }
    }

    fn build_frame(
        &mut self,
        memory: &mut GuestMemory,
        procedure: &Procedure,
        raw: &Win64Args,
        prefix: usize,
    ) -> Result<u64, u32> {
        let size = (procedure.slots + 1).checked_mul(8).ok_or(BAD_STUB)?;
        let frame = memory
            .map_heap_allocation(PROCESS_HEAP, size)
            .map_err(|_| NO_MEMORY)?;
        self.frame = Some(frame);
        let explicit = match procedure.binding {
            BindingSource::Explicit {
                slot,
                indirect,
                context: false,
            } => Some((slot, indirect)),
            BindingSource::Implicit | BindingSource::None => None,
            _ => return Err(BAD_STUB),
        };
        let returns = procedure.params.iter().find(|p| p.returns).map(|p| p.slot);
        for index in 0..procedure.slots {
            let value = if returns == Some(index) {
                0
            } else if let Some((handle_slot, indirect)) = explicit
                && handle_slot == index
            {
                if indirect {
                    let pointer = slot(frame, procedure.slots)?;
                    mem(memory.write_u64(pointer, self.pending.id))?;
                    pointer
                } else {
                    self.pending.id
                }
            } else {
                mem(raw.get(prefix + index, memory))?
            };
            mem(memory.write_u64(slot(frame, index)?, value))?;
        }
        Ok(frame)
    }

    fn start_procedure(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, u32> {
        self.set_kind(StreamKind::Procedure)?;
        if self.procedure.is_some() {
            return self.decode_procedure(memory);
        }
        let Request::Procedure { v3, args } = self.request else {
            return Err(BAD_STUB);
        };
        let incoming = if self.pending.handle.encode {
            None
        } else {
            let bytes = current_record(memory, &self.pending.handle)?;
            if bytes.len() < 8 && matches!(self.pending.handle.style, Style::Incremental { .. }) {
                return self.request_read(memory, 8 - bytes.len());
            }
            if classify_prefix(&bytes)? != StreamKind::Procedure {
                return Err(BAD_STUB);
            }
            if bytes.len() < PROCEDURE_HEADER_SIZE
                && matches!(self.pending.handle.style, Style::Incremental { .. })
            {
                return self.request_read(memory, PROCEDURE_HEADER_SIZE - bytes.len());
            }
            Some(mes::read_procedure_header(&bytes).map_err(header_status)?)
        };
        let syntax = incoming.map_or(self.pending.handle.syntax, |identity| identity.syntax);
        self.pending.handle.syntax = syntax;
        let procedure = if v3 {
            procedure::proxy_mes_procedure(memory, args.rdx, args.r8 as u32, syntax)?
        } else {
            if syntax != Syntax::Ndr20 {
                return Err(UNSUPPORTED_SYNTAX);
            }
            procedure::parse20_mes(memory, args.rdx, args.r8)?
        };
        let operation = if self.pending.handle.encode { 1 } else { 2 };
        if procedure.encoding & operation == 0 || procedure.interface_address == 0 {
            return Err(BAD_STUB);
        }
        if let Some(identity) = incoming {
            compare_identity(identity, &procedure)?;
        }
        (self.allocate, self.free) = stub_callbacks(memory, procedure.stub)?;
        let frame = self.build_frame(memory, &procedure, &args, if v3 { 4 } else { 3 })?;
        let identity = ProcedureIdentity {
            syntax,
            endian: Endian::Little,
            interface: procedure.interface,
            number: procedure.number,
        };
        let is_encode = self.pending.handle.encode;
        if is_encode {
            self.encode_data =
                mes::encode_procedure(identity, &encode_procedure_args(memory, &procedure, frame)?)
                    .map_err(|_| BAD_STUB)?;
            self.pending.handle.last_proc = Some(identity);
        }
        self.procedure = Some(procedure);
        if is_encode {
            self.encode_next(memory)
        } else {
            self.decode_procedure(memory)
        }
    }

    fn inquire(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, u32> {
        let Request::Inquiry { interface, number } = self.request else {
            return Err(INVALID_ARG);
        };
        if interface == 0
            || number == 0
            || !memory.can_write(interface, 20)
            || !memory.can_write(number, 4)
        {
            return Err(INVALID_ARG);
        }
        if self.pending.handle.encode {
            let result = inquiry_direct(memory, &self.pending.handle, interface, number)
                .unwrap_or_else(u64::from);
            return self.finish(memory, result);
        }
        if self.pending.handle.kind == Some(StreamKind::Type) {
            return self.finish(memory, UNKNOWN_IF as u64);
        }
        let bytes = current_record(memory, &self.pending.handle)?;
        let incremental = matches!(self.pending.handle.style, Style::Incremental { .. });
        if bytes.len() < 16 && incremental {
            return self.request_read(memory, 16 - bytes.len());
        }
        match classify_prefix(&bytes) {
            Ok(StreamKind::Type) => {
                self.set_kind(StreamKind::Type)?;
                return self.finish(memory, UNKNOWN_IF as u64);
            }
            Ok(StreamKind::Procedure) => self.set_kind(StreamKind::Procedure)?,
            Err(status) => return self.finish(memory, status as u64),
        }
        if bytes.len() < PROCEDURE_HEADER_SIZE && incremental {
            return self.request_read(memory, PROCEDURE_HEADER_SIZE - bytes.len());
        }
        let result = match mes::read_procedure_header(&bytes) {
            Ok(identity) => identity_out(memory, identity, interface, number)
                .map(|_| 0)
                .unwrap_or_else(u64::from),
            Err(error) => u64::from(header_status(error)),
        };
        self.finish(memory, result)
    }

    fn encode_next(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, u32> {
        let handle = &mut self.pending.handle;
        let new_size = handle
            .cursor
            .checked_add(self.encode_data.len())
            .ok_or(INVALID_BUFFER)?;
        if new_size > MAX_BYTES {
            return Err(INVALID_BUFFER);
        }
        match handle.style {
            Style::Fixed {
                buffer,
                capacity,
                size_out,
            } => {
                if new_size > capacity
                    || !memory.can_write(add(buffer, handle.cursor)?, self.encode_data.len())
                    || !memory.can_write(size_out, 4)
                {
                    return Err(INVALID_BUFFER);
                }
                mem(memory.write_bytes(add(buffer, handle.cursor)?, &self.encode_data))?;
                handle.cursor = new_size;
                mem(memory.write_u32(size_out, new_size as u32))?;
                self.finish(memory, self.return_value)
            }
            Style::Dynamic { .. } => {
                if self.free == 0 {
                    return Err(BAD_STUB);
                }
                self.stage = Stage::DynamicAllocate;
                Self::call(self.allocate, [new_size as u64, 0, 0, 0])
            }
            Style::Incremental { user, alloc, .. } => {
                mem(memory.write_u64(self.scratch, 0))?;
                mem(memory.write_u32(add(self.scratch, 8)?, self.encode_data.len() as u32))?;
                self.stage = Stage::AllocateBuffer;
                Self::call(alloc, [user, self.scratch, add(self.scratch, 8)?, 0])
            }
        }
    }

    fn request_read(
        &mut self,
        memory: &mut GuestMemory,
        requested: usize,
    ) -> Result<CallbackStep, u32> {
        let Style::Incremental { user, read, .. } = self.pending.handle.style else {
            return Err(BAD_STUB);
        };
        self.attempts += 1;
        if self.attempts > 1024 || requested == 0 || requested > MAX_BYTES {
            return Err(BAD_STUB);
        }
        mem(memory.write_u64(self.scratch, 0))?;
        mem(memory.write_u32(add(self.scratch, 8)?, requested as u32))?;
        self.stage = Stage::ReadBuffer(requested);
        self.pending.stream_touched = true;
        Self::call(read, [user, self.scratch, add(self.scratch, 8)?, 0])
    }

    fn decode_type(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, u32> {
        let object = self.object.as_ref().ok_or(BAD_STUB)?;
        if matches!(self.pending.handle.style, Style::Incremental { .. }) {
            let needed = remaining_bytes(&self.pending.handle, object)?;
            if needed != 0 {
                return self.request_read(memory, needed);
            }
        }
        let (plan, consumed) = decode_object(memory, &self.pending.handle, object)?;
        self.prepare_plans(memory, vec![plan], consumed, 0)
    }

    fn decode_procedure(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, u32> {
        let procedure = self.procedure.as_ref().ok_or(BAD_STUB)?;
        let types: Vec<_> = parameters(procedure, false)
            .map(|param| param.ty.clone())
            .collect();
        let bytes = current_record(memory, &self.pending.handle)?;
        let (identity, graphs, consumed) =
            match mes::decode_procedure_progress(&types, &bytes).map_err(|_| BAD_STUB)? {
                mes::ProcedureProgress::Complete(identity, graphs, consumed) => {
                    (identity, graphs, consumed)
                }
                mes::ProcedureProgress::NeedBytes(needed)
                    if matches!(self.pending.handle.style, Style::Incremental { .. }) =>
                {
                    // A procedure record carries no byte count. The decoder
                    // supplies its exact next minimum demand (including known
                    // scalar-array/string spans). Round to the DCE record's
                    // eight-byte alignment and retain the partial record.
                    let missing = needed
                        .checked_sub(bytes.len())
                        .filter(|n| *n != 0)
                        .ok_or(BAD_STUB)?;
                    let requested = missing.checked_add(7).ok_or(INVALID_BUFFER)? & !7;
                    if self
                        .pending
                        .handle
                        .data
                        .len()
                        .checked_add(requested)
                        .ok_or(INVALID_BUFFER)?
                        > MAX_BYTES
                    {
                        return Err(INVALID_BUFFER);
                    }
                    return self.request_read(memory, requested);
                }
                mes::ProcedureProgress::NeedBytes(_) => return Err(BAD_STUB),
            };
        compare_identity(identity, procedure)?;
        let Request::Procedure { v3, args } = self.request else {
            return Err(BAD_STUB);
        };
        let (plans, result) = decode_procedure_plans(
            memory,
            procedure,
            self.frame.ok_or(BAD_STUB)?,
            &graphs,
            if v3 { args.r9 } else { 0 },
        )?;
        self.prepare_plans(memory, plans, consumed, result)
    }

    fn prepare_plans(
        &mut self,
        memory: &mut GuestMemory,
        plans: Vec<DecodePlan>,
        consumed: usize,
        value: u64,
    ) -> Result<CallbackStep, u32> {
        self.plans = plans;
        self.plan_index = 0;
        self.consumed = consumed;
        self.return_value = value;
        self.allocate_next(memory)
    }

    fn allocate_next(&mut self, memory: &mut GuestMemory) -> Result<CallbackStep, u32> {
        while let Some(plan) = self.plans.get(self.plan_index) {
            if let Some(size) = plan.next_allocation() {
                self.allocation_bytes = self.allocation_bytes.checked_add(size).ok_or(NO_MEMORY)?;
                if self.allocation_bytes > MAX_BYTES {
                    return Err(NO_MEMORY);
                }
                if self.free == 0 {
                    return Err(BAD_STUB);
                }
                self.stage = Stage::AllocateObject;
                return Self::call(self.allocate, [size as u64, 0, 0, 0]);
            }
            self.plan_index += 1;
        }
        validate_plans(&self.plans, memory)?;
        for plan in &self.plans {
            plan.write(memory)?;
        }
        self.pending.handle.cursor = self
            .pending
            .handle
            .cursor
            .checked_add(self.consumed)
            .ok_or(INVALID_BUFFER)?;
        self.finish(memory, self.return_value)
    }

    fn cleanup(&mut self, status: u32, memory: &mut GuestMemory) -> Result<CallbackStep, u32> {
        if self.free != 0
            && let Some(address) = self.allocations.pop()
        {
            self.stage = Stage::Cleanup(status);
            return Self::call(self.free, [address, 0, 0, 0]);
        }
        self.release_frame(memory);
        Err(status)
    }

    fn step(&mut self, result: u64, memory: &mut GuestMemory) -> Result<CallbackStep, u32> {
        match std::mem::replace(&mut self.stage, Stage::ReadBuffer(0)) {
            Stage::AllocateBuffer => {
                let Style::Incremental { user, write, .. } = self.pending.handle.style else {
                    return Err(BAD_STUB);
                };
                let buffer = mem(memory.read_u64(self.scratch))?;
                let size = mem(memory.read_u32(add(self.scratch, 8)?))? as usize;
                self.attempts += 1;
                let align = self.alignment();
                if self.attempts > 1024
                    || buffer == 0
                    || !buffer.is_multiple_of(align as u64)
                    || size == 0
                    || !size.is_multiple_of(align)
                {
                    return Err(INVALID_BUFFER);
                }
                let count = size.min(self.encode_data.len());
                mem(memory.write_bytes(buffer, &self.encode_data[..count]))?;
                self.stage = Stage::WriteBuffer(count);
                self.pending.stream_touched = true;
                Self::call(write, [user, buffer, count as u64, 0])
            }
            Stage::WriteBuffer(count) => {
                self.pending.handle.cursor = self
                    .pending
                    .handle
                    .cursor
                    .checked_add(count)
                    .ok_or(INVALID_BUFFER)?;
                self.encode_data.drain(..count);
                if self.encode_data.is_empty() {
                    self.finish(memory, self.return_value)
                } else {
                    self.encode_next(memory)
                }
            }
            Stage::DynamicAllocate => {
                if result == 0 {
                    return Err(NO_MEMORY);
                }
                let align = self.alignment();
                let handle = &mut self.pending.handle;
                let Style::Dynamic {
                    buffer_out,
                    size_out,
                    previous,
                } = &mut handle.style
                else {
                    return Err(BAD_STUB);
                };
                let old = *previous;
                if old == result {
                    return Err(BAD_STUB);
                }
                self.allocations.push(result);
                if !result.is_multiple_of(align as u64) {
                    return Err(INVALID_BUFFER);
                }
                handle.data.append(&mut self.encode_data);
                if !memory.can_write(result, handle.data.len())
                    || !memory.can_write(*buffer_out, 8)
                    || !memory.can_write(*size_out, 4)
                {
                    return Err(INVALID_BUFFER);
                }
                mem(memory.write_bytes(result, &handle.data))?;
                mem(memory.write_u64(*buffer_out, result))?;
                mem(memory.write_u32(*size_out, handle.data.len() as u32))?;
                *previous = result;
                handle.cursor = handle.data.len();
                self.allocations.clear();
                if old != 0 {
                    self.release_frame(memory);
                    self.pending.commit();
                    self.stage = Stage::DynamicFree;
                    Self::call(self.free, [old, 0, 0, 0])
                } else {
                    self.finish(memory, self.return_value)
                }
            }
            Stage::DynamicFree => Ok(CallbackStep::Return(self.return_value)),
            Stage::Cleanup(status) => self.cleanup(status, memory),
            Stage::ReadBuffer(requested) => {
                let buffer = mem(memory.read_u64(self.scratch))?;
                let size = mem(memory.read_u32(add(self.scratch, 8)?))? as usize;
                if size == 0 && matches!(self.request, Request::Inquiry { .. }) {
                    return self.finish(memory, UNKNOWN_IF as u64);
                }
                let align = self.alignment();
                if buffer == 0
                    || size == 0
                    || size > requested
                    || !size.is_multiple_of(align)
                    || !buffer.is_multiple_of(align as u64)
                    || self
                        .pending
                        .handle
                        .data
                        .len()
                        .checked_add(size)
                        .ok_or(INVALID_BUFFER)?
                        > MAX_BYTES
                {
                    return Err(INVALID_BUFFER);
                }
                self.pending.handle.data.extend(read(memory, buffer, size)?);
                self.start(memory)
            }
            Stage::AllocateObject => {
                if self.allocations.contains(&result) {
                    return Err(BAD_STUB);
                }
                self.plans
                    .get_mut(self.plan_index)
                    .ok_or(BAD_STUB)?
                    .assign(result)?;
                self.allocations.push(result);
                self.allocate_next(memory)
            }
        }
    }
}

impl CallbackTask for Task {
    fn abandon(&mut self, memory: &mut GuestMemory) {
        self.release_frame(memory);
    }

    fn resume(
        &mut self,
        result: u64,
        _: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        match self.step(result, memory) {
            Ok(next) => Ok(next),
            Err(status) if matches!(self.request, Request::Inquiry { .. }) => {
                Ok(CallbackStep::Return(status as u64))
            }
            Err(status) => self.cleanup(status, memory).map_err(fault),
        }
    }
}

fn start_task(mut task: Task, memory: &mut GuestMemory) -> Result<CallbackStart, ExitReason> {
    let step = match task.start(memory) {
        Ok(step) => step,
        Err(status) => {
            task.release_frame(memory);
            if matches!(task.request, Request::Inquiry { .. }) {
                return Ok(CallbackStart::Return(status as u64));
            }
            return Err(fault(status));
        }
    };
    match step {
        CallbackStep::Return(value) => Ok(CallbackStart::Return(value)),
        CallbackStep::Call { entry, args } => Ok(CallbackStart::Call {
            task: Box::new(task),
            entry,
            args,
        }),
    }
}

pub(super) fn start(
    symbol: &str,
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    scratch: u64,
    args: &[u64],
) -> Result<CallbackStart, ExitReason> {
    let task = Task::new(
        state,
        args[0],
        scratch,
        Request::Type {
            symbol: symbol.to_string(),
            args: args.to_vec(),
        },
    )
    .map_err(fault)?;
    if task.pending.handle.encode != symbol.contains("Encode") {
        return Err(fault(INVALID_ARG));
    }
    start_task(task, memory)
}

pub(super) fn proc_start(
    symbol: &str,
    state: &Arc<ServicesState>,
    args: &Win64Args,
    memory: &mut GuestMemory,
    scratch: u64,
) -> Result<CallbackStart, ExitReason> {
    let task = Task::new(
        state,
        args.rcx,
        scratch,
        Request::Procedure {
            v3: symbol.ends_with('3'),
            args: *args,
        },
    )
    .map_err(fault)?;
    start_task(task, memory)
}

pub(super) fn inquiry_start(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    scratch: u64,
    args: &[u64],
) -> Result<CallbackStart, ExitReason> {
    match Task::new(
        state,
        args[0],
        scratch,
        Request::Inquiry {
            interface: args[1],
            number: args[2],
        },
    ) {
        Ok(task) => start_task(task, memory),
        Err(status) => Ok(CallbackStart::Return(status as u64)),
    }
}
