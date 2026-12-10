// SPDX-License-Identifier: GPL-3.0-or-later

//! The local interpreted-RPC path constructs real neutral NDR parameter
//! streams and independent native server arguments. The callback dispatcher
//! supplies the Win64 home area and stack arguments and crosses SEH normally.

use super::{
    binding, context,
    marshal::{BAD_STUB, DecodePlan, NO_MEMORY, extent, native_size, read_graph_with_frame},
    procedure::{self, BindingSource, Parameter, Procedure},
};
use crate::cpu::ExitReason;
use crate::imports::{CallbackStart, CallbackStep, CallbackTask, Win64Args};
use crate::memory::{GuestMemory, PROCESS_HEAP};
use crate::services::ServicesState;
use std::collections::BTreeMap;
use std::sync::Arc;
use xenora_rpc::ndr::{self, Endian, Graph, PointerKind, Syntax, Type, Value};

const INVALID_BINDING: u32 = 1702;
const SERVER_UNAVAILABLE: u32 = 1722;
const UNSUPPORTED_SYNTAX: u32 = 1730;
const NULL_REF: u32 = 1780;
const LIMIT: usize = 1 << 20;

fn raised(code: u32) -> ExitReason {
    ExitReason::ServiceRaised(code)
}

fn mem<T>(result: Result<T, crate::memory::MemoryError>) -> Result<T, u32> {
    result.map_err(|_| BAD_STUB)
}

fn at(base: u64, offset: u64) -> Result<u64, u32> {
    base.checked_add(offset).ok_or(BAD_STUB)
}

fn slot(base: u64, index: usize) -> Result<u64, u32> {
    at(base, (index as u64).checked_mul(8).ok_or(BAD_STUB)?)
}

fn read_ptr(memory: &GuestMemory, address: u64) -> Result<u64, u32> {
    mem(memory.read_u64(address))
}

fn parameters(proc: &Procedure, output: bool) -> impl Iterator<Item = &Parameter> {
    proc.params.iter().filter(move |param| {
        if output {
            param.output || param.returns
        } else {
            param.input && !param.returns
        }
    })
}

#[derive(Default)]
struct Arena {
    allocations: Vec<u64>,
    bytes: usize,
}
impl Arena {
    fn alloc(&mut self, memory: &mut GuestMemory, size: usize) -> Result<u64, u32> {
        let size = size.max(1);
        self.bytes = self.bytes.checked_add(size).ok_or(NO_MEMORY)?;
        if self.bytes > LIMIT || self.allocations.len() >= 16384 {
            return Err(NO_MEMORY);
        }
        let address = memory
            .map_heap_allocation(PROCESS_HEAP, size)
            .map_err(|_| NO_MEMORY)?;
        self.allocations.push(address);
        Ok(address)
    }

    fn release(&mut self, memory: &mut GuestMemory) {
        for address in self.allocations.drain(..).rev() {
            memory.release_heap_allocation(PROCESS_HEAP, address);
        }
        self.bytes = 0;
    }
}

fn resolve_binding(
    services: &ServicesState,
    memory: &GuestMemory,
    procedure: &Procedure,
    frame: u64,
) -> Result<u64, u32> {
    let binding = match procedure.binding {
        BindingSource::Explicit {
            slot: index,
            indirect,
            context: is_context,
        } => {
            let mut handle = read_ptr(memory, slot(frame, index)?)?;
            if indirect {
                handle = read_ptr(memory, handle)?;
            }
            if is_context {
                context::client_binding(services, handle)?
            } else {
                handle
            }
        }
        BindingSource::Implicit | BindingSource::Auto => {
            let address = read_ptr(memory, at(procedure.stub, 24)?)?;
            read_ptr(memory, address)?
        }
        BindingSource::Callback | BindingSource::None => return Err(INVALID_BINDING),
    };
    if !binding::binding_is_live(services, binding) {
        return Err(INVALID_BINDING);
    }
    Ok(binding)
}

fn is_context_type(ty: &Type) -> bool {
    matches!(ty, Type::ContextHandle)
        || matches!(ty, Type::Pointer { kind: PointerKind::Ref, target } if matches!(target.as_ref(), Type::ContextHandle))
}

fn object_address(memory: &GuestMemory, param: &Parameter, frame: u64) -> Result<u64, u32> {
    let address = slot(frame, param.slot)?;
    if param.by_ref {
        let object = read_ptr(memory, address)?;
        if object == 0 {
            return Err(NULL_REF);
        }
        Ok(object)
    } else {
        Ok(address)
    }
}

fn context_address(memory: &GuestMemory, param: &Parameter, frame: u64) -> Result<u64, u32> {
    let address = object_address(memory, param, frame)?;
    if matches!(param.ty, Type::Pointer { .. }) {
        let pointer = read_ptr(memory, address)?;
        if pointer == 0 {
            return Err(NULL_REF);
        }
        Ok(pointer)
    } else {
        Ok(address)
    }
}

fn context_graph(ty: &Type, wire: [u8; 20]) -> Graph {
    if matches!(ty, Type::Pointer { .. }) {
        Graph {
            root: Value::Pointer(Some(1)),
            referents: BTreeMap::from([(1, Value::ContextHandle(wire))]),
        }
    } else {
        Graph {
            root: Value::ContextHandle(wire),
            referents: BTreeMap::new(),
        }
    }
}

fn context_value(graph: &Graph) -> Result<[u8; 20], u32> {
    let value = match &graph.root {
        Value::Pointer(Some(id)) => graph.referents.get(id).ok_or(BAD_STUB)?,
        value => value,
    };
    match value {
        Value::ContextHandle(wire) => Ok(*wire),
        _ => Err(BAD_STUB),
    }
}

fn graph_at(
    services: &ServicesState,
    memory: &GuestMemory,
    param: &Parameter,
    frame: u64,
    binding: u64,
    server: bool,
) -> Result<Graph, u32> {
    if is_context_type(&param.ty) {
        let value = read_ptr(memory, context_address(memory, param, frame)?)?;
        let wire = if server {
            context::server_wire(services, binding, value)?
        } else {
            context::client_wire(services, binding, value)?
        };
        return Ok(context_graph(&param.ty, wire));
    }
    read_graph_with_frame(
        memory,
        &param.ty,
        object_address(memory, param, frame)?,
        frame,
    )
}

fn stream(
    services: &ServicesState,
    memory: &GuestMemory,
    procedure: &Procedure,
    frame: u64,
    binding: u64,
    output: bool,
    endian: Endian,
) -> Result<Vec<u8>, u32> {
    let mut values = Vec::new();
    for param in parameters(procedure, output) {
        let graph = graph_at(services, memory, param, frame, binding, output)?;
        values.push((param.ty.clone(), graph));
    }
    ndr::encode_parameters(procedure.syntax, endian, &values).map_err(|_| BAD_STUB)
}

fn decode_stream(
    procedure: &Procedure,
    output: bool,
    endian: Endian,
    bytes: &[u8],
) -> Result<Vec<Graph>, u32> {
    let types: Vec<_> = parameters(procedure, output)
        .map(|p| p.ty.clone())
        .collect();
    ndr::decode_parameters(procedure.syntax, endian, &types, bytes).map_err(|_| BAD_STUB)
}

fn materialize_input(
    services: &ServicesState,
    memory: &mut GuestMemory,
    arena: &mut Arena,
    param: &Parameter,
    frame: u64,
    binding: u64,
    graph: &Graph,
) -> Result<(), u32> {
    let slot_address = slot(frame, param.slot)?;
    if is_context_type(&param.ty) {
        let server = context::server_value(services, binding, context_value(graph)?)?;
        let address = if param.by_ref || matches!(param.ty, Type::Pointer { .. }) {
            let address = arena.alloc(memory, 8)?;
            mem(memory.write_u64(slot_address, address))?;
            address
        } else {
            slot_address
        };
        return mem(memory.write_u64(address, server));
    }
    let root = if param.by_ref {
        let address = arena.alloc(memory, extent(&param.ty, &graph.root)?)?;
        mem(memory.write_u64(slot_address, address))?;
        address
    } else {
        slot_address
    };
    let mut plan = DecodePlan::new(&param.ty, graph, root)?;
    while let Some(size) = plan.next_allocation() {
        plan.assign(arena.alloc(memory, size)?)?;
    }
    plan.write(memory)
}

fn prepare_output(
    memory: &mut GuestMemory,
    arena: &mut Arena,
    param: &Parameter,
    frame: u64,
) -> Result<(), u32> {
    let address = slot(frame, param.slot)?;
    if param.by_ref {
        let value = arena.alloc(memory, native_size(&param.ty)?)?;
        return mem(memory.write_u64(address, value));
    }
    match &param.ty {
        Type::Pointer {
            kind: PointerKind::Ref,
            target,
        } => {
            let value = arena.alloc(memory, native_size(target)?)?;
            mem(memory.write_u64(address, value))
        }
        _ => Err(BAD_STUB),
    }
}

fn prepare_server(
    services: &ServicesState,
    memory: &mut GuestMemory,
    arena: &mut Arena,
    procedure: &Procedure,
    binding: u64,
    endian: Endian,
    request: &[u8],
) -> Result<(u64, Vec<u64>), u32> {
    let graph_values = decode_stream(procedure, false, endian, request)?;
    let frame = arena.alloc(memory, procedure.slots * 8)?;
    for (param, graph) in parameters(procedure, false).zip(&graph_values) {
        materialize_input(services, memory, arena, param, frame, binding, graph)?;
    }
    for param in procedure
        .params
        .iter()
        .filter(|p| p.output && !p.input && !p.returns)
    {
        prepare_output(memory, arena, param, frame)?;
    }
    if let BindingSource::Explicit {
        slot: index,
        indirect,
        context: false,
    } = procedure.binding
    {
        let value = if indirect {
            let pointer = arena.alloc(memory, 8)?;
            mem(memory.write_u64(pointer, binding))?;
            pointer
        } else {
            binding
        };
        mem(memory.write_u64(slot(frame, index)?, value))?;
    }
    // The copy is a real second NDR pass. It also establishes correlations
    // involving a different parameter in the server's reconstructed frame.
    // Context graphs require translation from server-native pointers, so they
    // are verified by the context table at materialization instead.
    if !procedure.params.iter().any(|p| is_context_type(&p.ty)) {
        let canonical: Vec<_> = parameters(procedure, false)
            .zip(&graph_values)
            .map(|(param, graph)| (param.ty.clone(), graph.clone()))
            .collect();
        let canonical =
            ndr::encode_parameters(procedure.syntax, endian, &canonical).map_err(|_| BAD_STUB)?;
        let echoed = stream(services, memory, procedure, frame, binding, false, endian)?;
        if echoed != canonical {
            return Err(BAD_STUB);
        }
    }
    let arguments = procedure
        .params
        .iter()
        .find(|p| p.returns)
        .map_or(procedure.slots, |p| p.slot);
    let mut args = Vec::with_capacity(arguments);
    for index in 0..arguments {
        args.push(read_ptr(memory, slot(frame, index)?)?);
    }
    Ok((frame, args))
}

struct ClientResult {
    procedure: Procedure,
    frame: u64,
    return_pointer: u64,
    allocator: u64,
    free: u64,
}

enum ResultTarget {
    Client(ClientResult),
    Message {
        address: u64,
        allocator: u64,
        free: u64,
    },
}

struct CopyBack {
    plans: Vec<DecodePlan>,
    contexts: Vec<(u64, u64, [u8; 20])>,
    value: u64,
    plan_index: usize,
}

pub(super) fn response_root(
    param: &Parameter,
    memory: &GuestMemory,
    frame: u64,
    graph: &Graph,
) -> Result<Option<DecodePlan>, u32> {
    let address = object_address(memory, param, frame)?;
    if param.by_ref || !matches!(param.ty, Type::Pointer { .. }) {
        return Ok(Some(DecodePlan::new(&param.ty, graph, address)?));
    }
    let Type::Pointer { target, .. } = &param.ty else {
        return Err(BAD_STUB);
    };
    let client = read_ptr(memory, address)?;
    let Value::Pointer(id) = &graph.root else {
        return Err(BAD_STUB);
    };
    let Some(id) = id else {
        return if client == 0 { Ok(None) } else { Err(BAD_STUB) };
    };
    if client == 0 {
        return Err(NULL_REF);
    }
    let root = graph.referents.get(id).ok_or(BAD_STUB)?.clone();
    let referents = graph.referents.clone();
    let pointee = Graph { root, referents };
    Ok(Some(DecodePlan::new(target, &pointee, client)?))
}

fn build_copy_back(
    memory: &GuestMemory,
    target: &ClientResult,
    endian: Endian,
    response: &[u8],
) -> Result<CopyBack, u32> {
    let graphs = decode_stream(&target.procedure, true, endian, response)?;
    let mut copy = CopyBack {
        plans: Vec::new(),
        contexts: Vec::new(),
        value: 0,
        plan_index: 0,
    };
    for (param, graph) in parameters(&target.procedure, true).zip(&graphs) {
        if param.returns {
            let Value::Scalar(value) = graph.root else {
                return Err(BAD_STUB);
            };
            copy.value = value;
            if target.return_pointer != 0 {
                copy.plans
                    .push(DecodePlan::new(&param.ty, graph, target.return_pointer)?);
            }
        } else if is_context_type(&param.ty) {
            let dest = context_address(memory, param, target.frame)?;
            let old = if param.input {
                read_ptr(memory, dest)?
            } else {
                0
            };
            copy.contexts.push((dest, old, context_value(graph)?));
        } else if let Some(plan) = response_root(param, memory, target.frame, graph)? {
            copy.plans.push(plan);
        }
    }
    Ok(copy)
}

enum Stage {
    Server,
    Allocate(CopyBack),
    Message(Vec<u8>),
    Free(u32),
    Done,
}

struct Task {
    services: Arc<ServicesState>,
    binding: u64,
    procedure: Procedure,
    frame: u64,
    args: Vec<u64>,
    endian: Endian,
    target: ResultTarget,
    stage: Stage,
    arena: Arena,
    allocated: Vec<u64>,
    lease: Option<binding::CallLease>,
}

impl Task {
    fn initial(&self, entry: u64) -> ([u64; 4], u64) {
        let mut args = [0; 4];
        for (dst, src) in args.iter_mut().zip(&self.args) {
            *dst = *src;
        }
        (args, entry)
    }

    fn server_result(
        &mut self,
        result: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, u32> {
        if let Some(param) = self.procedure.params.iter().find(|p| p.returns) {
            mem(memory.write_u64(slot(self.frame, param.slot)?, result))?;
        }
        let response = stream(
            &self.services,
            memory,
            &self.procedure,
            self.frame,
            self.binding,
            true,
            self.endian,
        )?;
        match &self.target {
            ResultTarget::Client(client) => {
                let copy = build_copy_back(memory, client, self.endian, &response)?;
                self.next_allocation(copy, memory)
            }
            ResultTarget::Message {
                address,
                allocator,
                free,
            } => {
                if *allocator == 0 || *free == 0 {
                    return Err(NO_MEMORY);
                }
                mem(memory.check_write(at(*address, 16)?, 12))?;
                let entry = *allocator;
                let count = response.len() as u64;
                self.stage = Stage::Message(response);
                Ok(CallbackStep::Call {
                    entry,
                    args: [count.max(1), 0, 0, 0],
                })
            }
        }
    }

    fn next_allocation(
        &mut self,
        mut copy: CopyBack,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, u32> {
        while copy.plan_index < copy.plans.len() {
            if let Some(size) = copy.plans[copy.plan_index].next_allocation() {
                let ResultTarget::Client(client) = &self.target else {
                    return Err(BAD_STUB);
                };
                if client.allocator == 0 || client.free == 0 {
                    return Err(NO_MEMORY);
                }
                let entry = client.allocator;
                self.stage = Stage::Allocate(copy);
                return Ok(CallbackStep::Call {
                    entry,
                    args: [size as u64, 0, 0, 0],
                });
            }
            copy.plan_index += 1;
        }
        for plan in &copy.plans {
            plan.validate(memory)?;
        }
        for (address, _, _) in &copy.contexts {
            mem(memory.check_write(*address, 8))?;
        }
        let mut handles = Vec::new();
        for (address, old, wire) in copy.contexts {
            handles.push((
                address,
                context::install_client(&self.services, self.binding, old, wire)?,
            ));
        }
        for plan in &copy.plans {
            plan.write(memory)?;
        }
        for (address, handle) in handles {
            mem(memory.write_u64(address, handle))?;
        }
        self.arena.release(memory);
        self.allocated.clear();
        self.lease.take();
        Ok(CallbackStep::Return(copy.value))
    }

    fn cleanup_after_error(
        &mut self,
        status: u32,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        self.arena.release(memory);
        let free = match &self.target {
            ResultTarget::Client(client) => client.free,
            ResultTarget::Message { free, .. } => *free,
        };
        if free != 0
            && let Some(address) = self.allocated.pop()
        {
            self.stage = Stage::Free(status);
            return Ok(CallbackStep::Call {
                entry: free,
                args: [address, 0, 0, 0],
            });
        }
        self.lease.take();
        Err(raised(status))
    }

    fn step(&mut self, result: u64, memory: &mut GuestMemory) -> Result<CallbackStep, u32> {
        match std::mem::replace(&mut self.stage, Stage::Done) {
            Stage::Server => self.server_result(result, memory),
            Stage::Allocate(mut copy) => {
                if result == 0 {
                    return Err(NO_MEMORY);
                }
                if self.allocated.contains(&result) {
                    return Err(BAD_STUB);
                }
                self.allocated.push(result);
                copy.plans[copy.plan_index].assign(result)?;
                self.next_allocation(copy, memory)
            }
            Stage::Message(bytes) => {
                let ResultTarget::Message { address, .. } = self.target else {
                    return Err(BAD_STUB);
                };
                if result == 0 {
                    return Err(NO_MEMORY);
                }
                self.allocated.push(result);
                mem(memory.check_write(at(address, 16)?, 12))?;
                mem(memory.check_write(result, bytes.len()))?;
                mem(memory.write_bytes(result, &bytes))?;
                mem(memory.write_u64(at(address, 16)?, result))?;
                mem(memory.write_u32(at(address, 24)?, bytes.len() as u32))?;
                self.allocated.clear();
                self.arena.release(memory);
                self.lease.take();
                Ok(CallbackStep::Return(0))
            }
            Stage::Free(status) => Err(status),
            Stage::Done => Err(BAD_STUB),
        }
    }
}

impl CallbackTask for Task {
    fn stack_arguments(&self) -> &[u64] {
        if matches!(self.stage, Stage::Server) && self.args.len() > 4 {
            &self.args[4..]
        } else {
            &[]
        }
    }

    fn abandon(&mut self, memory: &mut GuestMemory) {
        self.arena.release(memory);
        self.lease.take();
    }

    fn resume(
        &mut self,
        result: u64,
        _: u64,
        memory: &mut GuestMemory,
    ) -> Result<CallbackStep, ExitReason> {
        match self.step(result, memory) {
            Ok(step) => Ok(step),
            Err(status) => self.cleanup_after_error(status, memory),
        }
    }
}

fn prepare_client(
    services: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    args: &Win64Args,
    procedure: Procedure,
    first: usize,
    return_pointer: u64,
    arena: &mut Arena,
) -> Result<(Task, u64), u32> {
    let client_frame = arena.alloc(memory, procedure.slots * 8)?;
    let arg_count = procedure
        .params
        .iter()
        .find(|p| p.returns)
        .map_or(procedure.slots, |p| p.slot);
    for index in 0..arg_count {
        mem(memory.write_u64(
            slot(client_frame, index)?,
            mem(args.get(first + index, memory))?,
        ))?;
    }
    let binding = resolve_binding(services, memory, &procedure, client_frame)?;
    let server = binding::resolve_server(services, binding, procedure.interface_address, memory)
        .map_err(|_| BAD_STUB)?
        .ok_or(SERVER_UNAVAILABLE)?;
    let (server_proc, routine) = procedure::server_procedure(memory, server, &procedure)?;
    let lease = binding::begin_server_call(services, server)?;
    let request = stream(
        services,
        memory,
        &procedure,
        client_frame,
        binding,
        false,
        Endian::Little,
    )?;
    let (frame, server_args) = prepare_server(
        services,
        memory,
        arena,
        &server_proc,
        binding,
        Endian::Little,
        &request,
    )?;
    let allocator = read_ptr(memory, at(procedure.stub, 8)?)?;
    let free = read_ptr(memory, at(procedure.stub, 16)?)?;
    Ok((
        Task {
            services: Arc::clone(services),
            binding,
            procedure: server_proc,
            frame,
            args: server_args,
            endian: Endian::Little,
            target: ResultTarget::Client(ClientResult {
                procedure,
                frame: client_frame,
                return_pointer,
                allocator,
                free,
            }),
            stage: Stage::Server,
            arena: std::mem::take(arena),
            allocated: Vec::new(),
            lease: Some(lease),
        },
        routine,
    ))
}

fn begin_task(
    memory: &mut GuestMemory,
    arena: &mut Arena,
    result: Result<(Task, u64), u32>,
) -> Result<CallbackStart, ExitReason> {
    match result {
        Ok((task, entry)) => {
            let (args, entry) = task.initial(entry);
            Ok(CallbackStart::Call {
                task: Box::new(task),
                entry,
                args,
            })
        }
        Err(status) => {
            arena.release(memory);
            Err(raised(status))
        }
    }
}

pub(super) fn start_client(
    services: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    args: &Win64Args,
    version3: bool,
) -> Result<CallbackStart, ExitReason> {
    let (procedure, first, return_pointer) = if version3 {
        (
            procedure::proxy_procedure(memory, args.rcx, args.rdx as u32),
            3,
            args.r8,
        )
    } else {
        (procedure::parse20(memory, args.rcx, args.rdx), 2, 0)
    };
    let procedure = procedure.map_err(raised)?;
    let syntax = procedure.syntax;
    let mut arena = Arena::default();
    let mut result = prepare_client(
        services,
        memory,
        args,
        procedure,
        first,
        return_pointer,
        &mut arena,
    );
    if version3 && syntax == Syntax::Ndr64 && matches!(result, Err(UNSUPPORTED_SYNTAX)) {
        arena.release(memory);
        // Only an unavailable transfer syntax permits negotiation down.
        // Malformed metadata or data must be reported as-is.
        let alternative =
            procedure::proxy_procedure_for_syntax(memory, args.rcx, args.rdx as u32, Syntax::Ndr20)
                .map_err(raised)?;
        result = prepare_client(
            services,
            memory,
            args,
            alternative,
            first,
            return_pointer,
            &mut arena,
        );
    }
    begin_task(memory, &mut arena, result)
}

fn prepare_message(
    services: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    message: u64,
    syntax: Syntax,
    arena: &mut Arena,
) -> Result<(Task, u64), u32> {
    let binding = read_ptr(memory, message)?;
    if !binding::binding_is_live(services, binding) {
        return Err(INVALID_BINDING);
    }
    let drep = mem(memory.read_u32(at(message, 8)?))?;
    let endian = match drep {
        0x10 => Endian::Little,
        0 if syntax == Syntax::Ndr20 => Endian::Big,
        _ => return Err(UNSUPPORTED_SYNTAX),
    };
    let buffer = read_ptr(memory, at(message, 16)?)?;
    let length = mem(memory.read_u32(at(message, 24)?))? as usize;
    let procnum = mem(memory.read_u32(at(message, 28)?))?;
    let transfer = read_ptr(memory, at(message, 32)?)?;
    if transfer != 0 {
        let mut id = [0; 20];
        mem(memory.read_bytes(transfer, &mut id))?;
        let expected = match syntax {
            Syntax::Ndr20 => xenora_rpc::mes::NDR20_SYNTAX,
            Syntax::Ndr64 => xenora_rpc::mes::NDR64_SYNTAX,
        };
        if id != expected {
            return Err(UNSUPPORTED_SYNTAX);
        }
    }
    let server_interface = read_ptr(memory, at(message, 40)?)?;
    if length > LIMIT {
        return Err(BAD_STUB);
    }
    let resolved = binding::resolve_server(services, binding, server_interface, memory)
        .map_err(|_| BAD_STUB)?
        .ok_or(SERVER_UNAVAILABLE)?;
    if resolved != server_interface {
        return Err(BAD_STUB);
    }
    let (procedure, entry) =
        procedure::server_from_message(memory, server_interface, syntax, procnum)?;
    let lease = binding::begin_server_call(services, server_interface)?;
    let mut request = vec![0; length];
    if !request.is_empty() {
        mem(memory.read_bytes(buffer, &mut request))?;
    }
    let (frame, args) = prepare_server(
        services, memory, arena, &procedure, binding, endian, &request,
    )?;
    let allocator = read_ptr(memory, at(procedure.stub, 8)?)?;
    let free = read_ptr(memory, at(procedure.stub, 16)?)?;
    Ok((
        Task {
            services: Arc::clone(services),
            binding,
            procedure,
            frame,
            args,
            endian,
            target: ResultTarget::Message {
                address: message,
                allocator,
                free,
            },
            stage: Stage::Server,
            arena: std::mem::take(arena),
            allocated: Vec::new(),
            lease: Some(lease),
        },
        entry,
    ))
}

pub(super) fn start_server(
    services: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    message: u64,
    syntax: Syntax,
) -> Result<CallbackStart, ExitReason> {
    let mut arena = Arena::default();
    let result = prepare_message(services, memory, message, syntax, &mut arena);
    begin_task(memory, &mut arena, result)
}
