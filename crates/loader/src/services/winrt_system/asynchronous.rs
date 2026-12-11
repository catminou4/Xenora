// SPDX-License-Identifier: GPL-3.0-or-later
//! Process-local operations with cooperative work and guest delegate invocation.
//! IAsyncInfo is a separate required interface. IAsyncAction and each
//! parameterized IAsyncOperation have their own IInspectable-based vtables.
use super::*;
const INFO: [u8; 16] = guid(0x00000036, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const ACTION: [u8; 16] = guid(
    0x5a648006,
    0x843a,
    0x4da9,
    [0x86, 0x5b, 0x9d, 0x26, 0xe5, 0xdf, 0xad, 0x7b],
);
const PROGRESS: &str = "b5d036d7-e297-498f-ba60-0289e76e23dd";
const OPERATION: &str = "9fc2b0bb-e446-44e2-aa61-9cab8f636af2";
const ABORT: i32 = 0x80004004u32 as i32;
const ILLEGAL_METHOD: i32 = 0x8000000eu32 as i32;
const ILLEGAL_DELEGATE: i32 = 0x80000018u32 as i32;
#[derive(Clone)]
pub(super) enum AsyncResult {
    Object(u64),
    U32(u32),
    Bool(bool),
    String(String),
    Error(i32),
    Unit,
}
struct Async {
    result: AsyncResult,
    pending: Option<streams::PendingLoad>,
    status: u32,
    status_observed: bool,
    closed: bool,
    handler: u64,
    assigned: bool,
}
impl Async {
    fn publish(&mut self) {
        if self.status == 0 {
            self.status = if matches!(self.result, AsyncResult::Error(_)) {
                3
            } else {
                1
            };
        }
    }
}
const INFO_METHODS: &[(&str, Method)] = &[
    ("AsyncId", id),
    ("AsyncStatus", status),
    ("AsyncError", error),
    ("AsyncCancel", unused),
    ("AsyncClose", unused),
];
const PROGRESS_METHODS: &[(&str, Method)] = &[
    ("AsyncPutProgress", unused),
    ("AsyncGetProgress", get_progress),
    ("AsyncPutCompleted", unused),
    ("AsyncGetCompleted", unused),
    ("AsyncGetResults", unused),
];
const OP_METHODS: &[(&str, Method)] = &[
    ("AsyncPutCompleted", unused),
    ("AsyncGetCompleted", unused),
    ("AsyncGetResults", unused),
];
fn unused(
    _: &Arc<ServicesState>,
    _: &Win64Args,
    _: &mut CpuState,
    _: &mut GuestMemory,
) -> Outcome<i32> {
    Ok(E_NOTIMPL)
}
fn new(
    state: &ServicesState,
    m: &mut GuestMemory,
    id: [u8; 16],
    result: AsyncResult,
    methods: &'static [(&'static str, Method)],
    pending: Option<streams::PendingLoad>,
) -> Result<u64, i32> {
    let owned = if let Some(load) = pending {
        vec![load.reader]
    } else if let AsyncResult::Object(p) = result {
        vec![p]
    } else {
        vec![]
    };
    let status = if pending.is_some() {
        0
    } else if matches!(result, AsyncResult::Error(_)) {
        3
    } else {
        1
    };
    let p = match create(
        state,
        m,
        "",
        &[
            Interface { iid: id, methods },
            Interface {
                iid: INFO,
                methods: INFO_METHODS,
            },
        ],
        Async {
            result,
            pending,
            status,
            status_observed: false,
            closed: false,
            handler: 0,
            assigned: false,
        },
    ) {
        Ok(p) => p,
        Err(e) => {
            if let Some(load) = pending {
                load.abandon(&mut lock(state));
            }
            for p in owned {
                release(state, m, p).map_err(|_| E_INVALIDARG)?;
            }
            return Err(e);
        }
    };
    lock(state).own(p, owned);
    Ok(p)
}
pub(super) fn async_operation(
    state: &ServicesState,
    m: &mut GuestMemory,
    result_signature: &str,
    result: AsyncResult,
) -> Result<u64, i32> {
    new(
        state,
        m,
        parameterized_iid(OPERATION, &[result_signature]),
        result,
        OP_METHODS,
        None,
    )
}
/// The reader is retained but no data or stream cursor is changed before a
/// cooperative completion boundary. A pending load is discarded on cancel.
pub(super) fn async_deferred(
    state: &ServicesState,
    m: &mut GuestMemory,
    result_signature: &str,
    pending: streams::PendingLoad,
) -> Result<u64, i32> {
    new(
        state,
        m,
        parameterized_iid(OPERATION, &[result_signature]),
        AsyncResult::Unit,
        OP_METHODS,
        Some(pending),
    )
}
pub(super) fn async_progress(
    state: &ServicesState,
    m: &mut GuestMemory,
    result_signature: &str,
    progress_signature: &str,
    result: AsyncResult,
) -> Result<u64, i32> {
    new(
        state,
        m,
        parameterized_iid(PROGRESS, &[result_signature, progress_signature]),
        result,
        PROGRESS_METHODS,
        None,
    )
}
fn get_progress(
    _: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    write_out(m, a.rdx, 0)
}
pub(super) fn async_action(
    state: &ServicesState,
    m: &mut GuestMemory,
    result: Result<(), i32>,
) -> Result<u64, i32> {
    new(
        state,
        m,
        ACTION,
        result.map_or_else(AsyncResult::Error, |()| AsyncResult::Unit),
        OP_METHODS,
        None,
    )
}
fn scalar(
    state: &ServicesState,
    a: &Win64Args,
    m: &mut GuestMemory,
    f: impl FnOnce(&Async, &Object) -> u32,
) -> Outcome<i32> {
    if a.rdx == 0 {
        return Ok(E_POINTER);
    }
    let rt = lock(state);
    let Some(o) = rt.object(a.rcx) else {
        return Ok(E_INVALIDARG);
    };
    let Some(obj) = o.payload.downcast_ref::<Async>() else {
        return Ok(E_INVALIDARG);
    };
    if obj.closed {
        return Ok(RO_E_CLOSED);
    }
    m.write_u32(a.rdx, f(obj, o)).map_err(fault)?;
    Ok(S_OK)
}
fn id(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    scalar(s, a, m, |_, o| o.serial as u32)
}
fn status(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    if a.rdx == 0 || m.check_write(a.rdx, 4).is_err() {
        return Ok(E_POINTER);
    }
    let should_publish = {
        let mut system = lock(s);
        let Some(operation) = system.get_mut::<Async>(a.rcx) else {
            return Ok(E_INVALIDARG);
        };
        if operation.closed {
            return Ok(RO_E_CLOSED);
        }
        if operation.status == 0 {
            std::mem::replace(&mut operation.status_observed, true)
        } else {
            false
        }
    };
    if should_publish && let Err(error) = publish(s, m, a.rcx)? {
        return Ok(error);
    }
    scalar(s, a, m, |o, _| o.status)
}
fn error(
    s: &Arc<ServicesState>,
    a: &Win64Args,
    _: &mut CpuState,
    m: &mut GuestMemory,
) -> Outcome<i32> {
    scalar(s, a, m, |o, _| match (o.status, &o.result) {
        (2, _) => ABORT as u32,
        (3, AsyncResult::Error(e)) => *e as u32,
        _ => 0,
    })
}
fn publish(s: &ServicesState, m: &mut GuestMemory, this: u64) -> Outcome<Result<u32, i32>> {
    let (status, reader) = {
        let mut rt = lock(s);
        let Some(obj) = rt.get_mut::<Async>(this) else {
            return Ok(Err(E_INVALIDARG));
        };
        if obj.closed {
            return Ok(Err(RO_E_CLOSED));
        }
        if obj.status != 0 {
            return Ok(Ok(obj.status));
        }
        let pending = obj.pending.take();
        let reader = if let Some(pending) = pending {
            let result = pending.finish(s, &mut rt);
            let object = rt
                .object_mut(this)
                .expect("live async operation under lock");
            let obj = object
                .payload
                .downcast_mut::<Async>()
                .expect("async payload under lock");
            obj.result = result;
            object.owned.clear();
            Some(pending.reader)
        } else {
            None
        };
        let obj = rt
            .get_mut::<Async>(this)
            .expect("live async operation under lock");
        obj.publish();
        (obj.status, reader)
    };
    if let Some(reader) = reader {
        release(s, m, reader)?;
    }
    Ok(Ok(status))
}
fn cancel(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    let owned = {
        let mut rt = lock(s);
        let Some(o) = rt.object_mut(a.rcx) else {
            return Ok(ret(E_INVALIDARG));
        };
        let Some(obj) = o.payload.downcast_mut::<Async>() else {
            return Ok(ret(E_INVALIDARG));
        };
        if obj.closed {
            return Ok(ret(RO_E_CLOSED));
        }
        if obj.status != 0 {
            return Ok(ret(S_OK));
        }
        obj.status = 2;
        obj.result = AsyncResult::Error(ABORT);
        let pending = obj.pending.take();
        let owned = std::mem::take(&mut o.owned);
        if let Some(load) = pending {
            load.abandon(&mut rt);
        }
        owned
    };
    for p in owned {
        release(s, m, p)?;
    }
    Ok(ret(S_OK))
}
fn ret(code: i32) -> CallbackStart {
    CallbackStart::Return(code as u32 as u64)
}
struct Completion {
    state: Arc<ServicesState>,
    operation: u64,
    handler: u64,
    status: u32,
    phase: u8,
}
impl CallbackTask for Completion {
    fn resume(&mut self, _: u64, _: u64, m: &mut GuestMemory) -> Outcome<CallbackStep> {
        self.phase += 1;
        let h = self.handler;
        match self.phase {
            1 => Ok(CallbackStep::Call {
                entry: delegate_method(m, h, 1)?,
                args: [h, 0, 0, 0],
            }),
            2 => Ok(CallbackStep::Call {
                entry: delegate_method(m, h, 3)?,
                args: [h, self.operation, self.status as u64, 0],
            }),
            3 => Ok(CallbackStep::Call {
                entry: delegate_method(m, h, 2)?,
                args: [h, 0, 0, 0],
            }),
            4 => {
                release(&self.state, m, self.operation)?;
                Ok(CallbackStep::Return(0))
            }
            _ => Ok(CallbackStep::Return(0)),
        }
    }
}
fn put(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    let add = if a.rdx == 0 {
        0
    } else {
        delegate_method(m, a.rdx, 1)?
    };
    let primary = {
        let mut rt = lock(s);
        let Some(o) = rt.object_mut(a.rcx) else {
            return Ok(ret(E_INVALIDARG));
        };
        let Some(obj) = o.payload.downcast_mut::<Async>() else {
            return Ok(ret(E_INVALIDARG));
        };
        if obj.closed {
            return Ok(ret(RO_E_CLOSED));
        }
        if obj.assigned {
            return Ok(ret(ILLEGAL_DELEGATE));
        }
        if a.rdx == 0 {
            return Ok(ret(S_OK));
        }
        let Some(refs) = o.refs.checked_add(1) else {
            return Ok(ret(E_OUTOFMEMORY));
        };
        o.refs = refs;
        obj.assigned = true;
        obj.handler = a.rdx;
        o.primary
    };
    let status = match publish(s, m, primary)? {
        Ok(status) => status,
        Err(e) => {
            release(s, m, primary)?;
            return Ok(ret(e));
        }
    };
    let task = Completion {
        state: Arc::clone(s),
        operation: primary,
        handler: a.rdx,
        status,
        phase: 0,
    };
    Ok(CallbackStart::Call {
        entry: add,
        args: [a.rdx, 0, 0, 0],
        task: Box::new(task),
    })
}
fn get(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    if a.rdx == 0 {
        return Ok(ret(E_POINTER));
    }
    let h = {
        let rt = lock(s);
        let Some(o) = rt.get::<Async>(a.rcx) else {
            return Ok(ret(E_INVALIDARG));
        };
        if o.closed {
            return Ok(ret(RO_E_CLOSED));
        }
        o.handler
    };
    m.write_u64(a.rdx, h).map_err(fault)?;
    if h == 0 {
        return Ok(ret(S_OK));
    }
    Ok(callback_sequence(
        vec![(delegate_method(m, h, 1)?, vec![h])],
        0,
    ))
}
fn close(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<CallbackStart> {
    let (handler, owned) = {
        let mut rt = lock(s);
        let Some(o) = rt.object_mut(a.rcx) else {
            return Ok(ret(E_INVALIDARG));
        };
        let Some(obj) = o.payload.downcast_mut::<Async>() else {
            return Ok(ret(E_INVALIDARG));
        };
        if obj.closed {
            return Ok(ret(S_OK));
        }
        if obj.status == 0 {
            return Ok(ret(ILLEGAL_METHOD));
        }
        obj.closed = true;
        obj.result = AsyncResult::Unit;
        (
            std::mem::take(&mut obj.handler),
            std::mem::take(&mut o.owned),
        )
    };
    for p in owned {
        release(s, m, p)?;
    }
    if handler == 0 {
        return Ok(ret(S_OK));
    }
    Ok(callback_sequence(
        vec![(delegate_method(m, handler, 2)?, vec![handler])],
        0,
    ))
}
pub(super) fn destroy_handler(rt: &mut System, obj: &mut Object) -> u64 {
    let Some(o) = obj.payload.downcast_mut::<Async>() else {
        return 0;
    };
    if let Some(load) = o.pending.take() {
        load.abandon(rt);
    }
    std::mem::take(&mut o.handler)
}
fn results(s: &Arc<ServicesState>, a: &Win64Args, m: &mut GuestMemory) -> Outcome<i32> {
    let pending = {
        let rt = lock(s);
        let Some(o) = rt.get::<Async>(a.rcx) else {
            return Ok(E_INVALIDARG);
        };
        if o.closed {
            return Ok(RO_E_CLOSED);
        }
        o.pending.is_some()
    };
    if pending {
        if a.rdx == 0 {
            return Ok(E_POINTER);
        }

        m.write_u32(a.rdx, 0).map_err(fault)?;
    }
    if let Err(e) = publish(s, m, a.rcx)? {
        return Ok(e);
    }
    let result = {
        let rt = lock(s);
        let Some(o) = rt.get::<Async>(a.rcx) else {
            return Ok(E_INVALIDARG);
        };
        if o.closed {
            return Ok(RO_E_CLOSED);
        }
        o.result.clone()
    };
    match result {
        AsyncResult::Error(e) => Ok(e),
        AsyncResult::Unit => Ok(S_OK),
        _ if a.rdx == 0 => Ok(E_POINTER),
        AsyncResult::Object(p) => {
            m.write_u64(a.rdx, 0).map_err(fault)?;
            if p != 0 && addref(s, p).is_none() {
                return Ok(ILLEGAL_METHOD);
            }
            if let Err(e) = m.write_u64(a.rdx, p) {
                release(s, m, p)?;
                return Err(fault(e));
            }
            Ok(S_OK)
        }
        AsyncResult::U32(v) => {
            m.write_u32(a.rdx, v).map_err(fault)?;
            Ok(S_OK)
        }
        AsyncResult::Bool(v) => {
            m.write_u8(a.rdx, u8::from(v)).map_err(fault)?;
            Ok(S_OK)
        }
        AsyncResult::String(v) => match hstring(s, m, &v) {
            Ok(h) => write_out(m, a.rdx, h),
            Err(e) => Ok(e),
        },
    }
}
pub(super) fn register(r: &mut ImportRegistry, s: &Arc<ServicesState>) {
    register_callback(r, s, "AsyncPutCompleted", put);
    register_callback(r, s, "AsyncGetCompleted", get);
    register_callback(r, s, "AsyncClose", close);
    register_callback(r, s, "AsyncCancel", cancel);
    register_callback(r, s, "AsyncGetResults", |s, a, m| results(s, a, m).map(ret));
    register_methods(
        r,
        s,
        &[
            Interface {
                iid: INFO,
                methods: INFO_METHODS,
            },
            Interface {
                iid: ACTION,
                methods: OP_METHODS,
            },
            Interface {
                iid: [0; 16],
                methods: PROGRESS_METHODS,
            },
        ],
    );
}
