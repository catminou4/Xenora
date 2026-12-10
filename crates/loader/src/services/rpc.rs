// SPDX-License-Identifier: GPL-3.0-or-later

//! Desktop DCE/RPC and serialization services over a process-local guest
//! registry. The transport layer is deliberately separate.

pub(crate) mod binding;
pub(crate) mod context;
mod invoke;
mod marshal;
pub(crate) mod mes;
mod procedure;

use crate::cpu::ExitReason;
use crate::imports::{CallbackStart, Win64Args};
use crate::memory::GuestMemory;
use crate::runtime::ServiceContext;
use crate::services::ServicesState;
use std::sync::Arc;
use xenora_rpc::ndr::Syntax;

macro_rules! mes_direct {
    ($name:ident, $symbol:literal, $result:ty, $($arg:ident: $ty:ty),*) => {
        pub(crate) fn $name(context: &mut ServiceContext<'_>, $($arg: $ty),*) -> Result<$result, ExitReason> {
            mes::direct($symbol, context.state, context.memory, &[$(u64::from($arg)),*])
                .map(|value| value as $result)
        }
    };
}
macro_rules! mes_callback {
    ($name:ident, $symbol:literal, $($arg:ident: $ty:ty),*) => {
        // Keep the generated adapter's fixed Win64 ABI parameter list.
        #[allow(clippy::too_many_arguments)]
        pub(crate) fn $name(state: &Arc<ServicesState>, memory: &mut GuestMemory, _: u64, scratch: u64, $($arg: $ty),*) -> Result<CallbackStart, ExitReason> {
            mes::start($symbol, state, memory, scratch, &[$(u64::from($arg)),*])
        }
    };
}

mes_direct!(mes_encode_incremental_handle_create, "MesEncodeIncrementalHandleCreate", u32, user: u64, allocate: u64, write: u64, handle: u64);
mes_direct!(mes_decode_incremental_handle_create, "MesDecodeIncrementalHandleCreate", u32, user: u64, read: u64, handle: u64);
mes_direct!(mes_incremental_handle_reset, "MesIncrementalHandleReset", u32, handle: u64, user: u64, allocate: u64, write: u64, read: u64, operation: u32);
mes_direct!(mes_encode_fixed_buffer_handle_create, "MesEncodeFixedBufferHandleCreate", u32, buffer: u64, size: u32, encoded: u64, handle: u64);
mes_direct!(mes_decode_buffer_handle_create, "MesDecodeBufferHandleCreate", u32, buffer: u64, size: u32, handle: u64);
mes_direct!(mes_encode_dyn_buffer_handle_create, "MesEncodeDynBufferHandleCreate", u32, buffer: u64, encoded: u64, handle: u64);
mes_direct!(mes_buffer_handle_reset, "MesBufferHandleReset", u32, handle: u64, style: u32, operation: u32, buffer: u64, size: u32, encoded: u64);
mes_direct!(mes_handle_free, "MesHandleFree", u32, handle: u64);
pub(crate) fn mes_inq_proc_encoding_id(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _: u64,
    scratch: u64,
    handle: u64,
    interface: u64,
    procnum: u64,
) -> Result<CallbackStart, ExitReason> {
    mes::inquiry_start(state, memory, scratch, &[handle, interface, procnum])
}
mes_direct!(ndr_mes_simple_type_align_size, "NdrMesSimpleTypeAlignSize", u64, handle: u64);
mes_direct!(ndr_mes_type_align_size2, "NdrMesTypeAlignSize2", u64, handle: u64, pickling: u64, stub: u64, format: u64, object: u64);
mes_direct!(ndr_mes_type_align_size3, "NdrMesTypeAlignSize3", u64, handle: u64, pickling: u64, proxy: u64, offsets: u64, index: u32, object: u64);

mes_callback!(ndr_mes_simple_type_encode, "NdrMesSimpleTypeEncode", handle: u64, stub: u64, object: u64, size: u32);
mes_callback!(ndr_mes_simple_type_decode, "NdrMesSimpleTypeDecode", handle: u64, object: u64, size: u32);
mes_callback!(ndr_mes_type_encode2, "NdrMesTypeEncode2", handle: u64, pickling: u64, stub: u64, format: u64, object: u64);
mes_callback!(ndr_mes_type_decode2, "NdrMesTypeDecode2", handle: u64, pickling: u64, stub: u64, format: u64, object: u64);
mes_callback!(ndr_mes_type_encode3, "NdrMesTypeEncode3", handle: u64, pickling: u64, proxy: u64, offsets: u64, index: u32, object: u64);
mes_callback!(ndr_mes_type_decode3, "NdrMesTypeDecode3", handle: u64, pickling: u64, proxy: u64, offsets: u64, index: u32, object: u64);

pub(crate) fn ndr_mes_proc_encode_decode2(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _: u64,
    scratch: u64,
    args: &Win64Args,
) -> Result<CallbackStart, ExitReason> {
    mes::proc_start("NdrMesProcEncodeDecode2", state, args, memory, scratch)
}
pub(crate) fn ndr_mes_proc_encode_decode3(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _: u64,
    scratch: u64,
    args: &Win64Args,
) -> Result<CallbackStart, ExitReason> {
    mes::proc_start("NdrMesProcEncodeDecode3", state, args, memory, scratch)
}
pub(crate) fn ndr_client_call2(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _: u64,
    _: u64,
    args: &Win64Args,
) -> Result<CallbackStart, ExitReason> {
    invoke::start_client(state, memory, args, false)
}
pub(crate) fn ndr_client_call3(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _: u64,
    _: u64,
    args: &Win64Args,
) -> Result<CallbackStart, ExitReason> {
    invoke::start_client(state, memory, args, true)
}
pub(crate) fn ndr_server_call2(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _: u64,
    _: u64,
    message: u64,
) -> Result<CallbackStart, ExitReason> {
    invoke::start_server(state, memory, message, Syntax::Ndr20)
}
pub(crate) fn ndr_server_call_ndr64(
    state: &Arc<ServicesState>,
    memory: &mut GuestMemory,
    _: u64,
    _: u64,
    message: u64,
) -> Result<CallbackStart, ExitReason> {
    invoke::start_server(state, memory, message, Syntax::Ndr64)
}
