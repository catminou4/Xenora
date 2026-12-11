// SPDX-License-Identifier: GPL-3.0-or-later

//! Current-thread AMD64 stack walking using the loader's PE exception tables.
//!
//! Public Microsoft Learn contracts: StackWalk64, STACKFRAME64, ADDRESS64,
//! KDHELP64 and SymFunctionTableAccess64. Xenora provides the native guest
//! memory and module-table operations when callbacks are null, and supports
//! flat addresses only. Kernel-mode frames and custom callbacks are outside
//! this model.

use super::initialized;
use crate::cpu::{CpuState, ExitReason, Register};
use crate::exceptions;
use crate::imports::{ENTRY_RETURN, ImportRegistry, ServiceStatus, Win64Args};
use crate::memory::GuestMemory;
use crate::services::{
    CURRENT_THREAD, ERROR_INVALID_ADDRESS, ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER,
    ERROR_NOACCESS, ERROR_NOT_SUPPORTED, GuestObject, ServicesState, THREAD_QUERY_RIGHTS,
    events::Waitable,
};
use std::sync::Arc;

const AMD64: u32 = 0x8664;
const FLAT: u32 = 3;
const FRAME_SIZE: usize = 264;
const CONTEXT_SIZE: usize = 0x4D0;
const PC: usize = 0;
const RETURN: usize = 16;
const FRAME: usize = 32;
const STACK: usize = 48;
const FUNCTION_TABLE: usize = 80;

fn value(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().expect("fixed field"))
}

fn flat(bytes: &[u8], offset: usize) -> bool {
    bytes[offset + 8..offset + 10] == [0; 2]
        && bytes[offset + 12..offset + 16] == FLAT.to_le_bytes()
}

fn set_address(bytes: &mut [u8], offset: usize, address: u64) {
    bytes[offset..offset + 8].copy_from_slice(&address.to_le_bytes());
    bytes[offset + 8..offset + 12].fill(0);
    bytes[offset + 12..offset + 16].copy_from_slice(&FLAT.to_le_bytes());
}

fn in_stack(address: u64, low: u64, high: u64) -> bool {
    address >= low && address.checked_add(8).is_some_and(|end| end <= high)
}

fn current_thread(state: &ServicesState, teb: u64, handle: u64) -> bool {
    if handle == CURRENT_THREAD {
        return true;
    }
    let id = state.thread_id_of(teb);
    let objects = state.objects.lock().expect("guest object state");
    match objects.handles.get(&handle) {
        Some(GuestObject::Thread(access)) => {
            id == state.thread_id && access & THREAD_QUERY_RIGHTS != 0
        }
        Some(GuestObject::Waitable { state, access }) => {
            access & THREAD_QUERY_RIGHTS != 0
                && matches!(*state.lock().expect("guest waitable state"), Waitable::Thread { id: thread, exit_code: None, .. } if thread == id)
        }
        _ => false,
    }
}

fn step(memory: &GuestMemory, ctx: &mut CpuState, low: u64, high: u64) -> Result<(), ExitReason> {
    let rsp = ctx.get(Register::Rsp);
    if !in_stack(rsp, low, high) || memory.fetch_instruction_byte(ctx.rip).is_err() {
        return Err(ExitReason::InvalidUnwind);
    }
    if let Some((base, entry)) = exceptions::lookup(memory, ctx.rip)? {
        exceptions::virtual_unwind_bounded(memory, base, entry, ctx, low, high)?;
    } else {
        ctx.rip = exceptions::read_u64(memory, rsp)?;
        ctx.set(Register::Rsp, rsp + 8);
    }
    if ctx.get(Register::Rsp) <= rsp {
        return Err(ExitReason::InvalidUnwind);
    }
    Ok(())
}

/// Computes each frame in a private context. Only validated results are
/// written to the guest frame and context buffers.
fn walk(
    memory: &mut GuestMemory,
    teb: u64,
    frame_address: u64,
    context_address: u64,
) -> Result<bool, u32> {
    if frame_address == 0 || context_address == 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let frame_end = frame_address
        .checked_add(FRAME_SIZE as u64)
        .ok_or(ERROR_NOACCESS)?;
    let context_end = context_address
        .checked_add(CONTEXT_SIZE as u64)
        .ok_or(ERROR_NOACCESS)?;
    if frame_address < context_end && context_address < frame_end {
        return Err(ERROR_INVALID_PARAMETER);
    }
    memory
        .check_write(frame_address, FRAME_SIZE)
        .map_err(|_| ERROR_NOACCESS)?;
    memory
        .check_write(context_address, CONTEXT_SIZE)
        .map_err(|_| ERROR_NOACCESS)?;
    if !memory.can_read(context_address, CONTEXT_SIZE) {
        return Err(ERROR_NOACCESS);
    }
    let mut frame = [0; FRAME_SIZE];
    memory
        .read_bytes(frame_address, &mut frame)
        .map_err(|_| ERROR_NOACCESS)?;
    let high = memory
        .read_u64(teb.checked_add(8).ok_or(ERROR_NOACCESS)?)
        .map_err(|_| ERROR_NOACCESS)?;
    let low = memory
        .read_u64(teb.checked_add(16).ok_or(ERROR_NOACCESS)?)
        .map_err(|_| ERROR_NOACCESS)?;
    if low >= high {
        return Err(ERROR_INVALID_ADDRESS);
    }
    if ![PC, FRAME, STACK]
        .into_iter()
        .all(|offset| flat(&frame, offset))
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let pc = value(&frame, PC);
    if pc == 0 {
        return Ok(false);
    }
    let rsp = value(&frame, STACK);
    let frame_pointer = value(&frame, FRAME);
    let return_address = value(&frame, RETURN);
    if !in_stack(rsp, low, high)
        || (frame_pointer != 0 && !in_stack(frame_pointer, low, high))
        || memory.fetch_instruction_byte(pc).is_err()
        || (return_address != 0
            && (!flat(&frame, RETURN) || memory.fetch_instruction_byte(return_address).is_err()))
    {
        return Err(ERROR_INVALID_ADDRESS);
    }
    let flags = memory
        .read_u32(context_address + 0x30)
        .map_err(|_| ERROR_NOACCESS)?;
    if flags & 0x0010_0003 != 0x0010_0003 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut ctx = CpuState::new(0, 0);
    exceptions::load_registers(memory, context_address, &mut ctx).map_err(|_| ERROR_NOACCESS)?;
    if ctx.rip != pc || ctx.get(Register::Rsp) != rsp {
        return Err(ERROR_INVALID_PARAMETER);
    }

    step(memory, &mut ctx, low, high).map_err(|_| ERROR_INVALID_ADDRESS)?;
    let next_rsp = ctx.get(Register::Rsp);
    let has_next = ctx.rip != 0 && ctx.rip != ENTRY_RETURN && in_stack(next_rsp, low, high);
    if has_next && memory.fetch_instruction_byte(ctx.rip).is_err() {
        // A corrupt return address is a failed unwind, not the end of a stack.
        return Err(ERROR_INVALID_ADDRESS);
    }
    if !has_next {
        // Leave an explicit end marker so a repeated call cannot restart.
        ctx.rip = 0;
    }
    let mut next = ctx.clone();
    let (entry, ret) = if has_next {
        let entry = exceptions::lookup(memory, ctx.rip)
            .ok()
            .flatten()
            .map_or(0, |(_, entry)| entry);
        // AddrReturn is a peek at the following frame. A corrupt later frame
        // must not discard the caller we already recovered. Its next explicit
        // walk reports the unwind failure, and the unavailable peek is zero.
        let ret = if step(memory, &mut next, low, high).is_ok()
            && next.rip != ENTRY_RETURN
            && in_stack(next.get(Register::Rsp), low, high)
            && memory.fetch_instruction_byte(next.rip).is_ok()
        {
            next.rip
        } else {
            0
        };
        (entry, ret)
    } else {
        (0, 0)
    };
    let rbp = ctx.get(Register::Rbp);
    set_address(&mut frame, PC, ctx.rip);
    set_address(&mut frame, RETURN, ret);
    set_address(&mut frame, STACK, next_rsp);
    set_address(
        &mut frame,
        FRAME,
        if in_stack(rbp, low, high) {
            rbp
        } else {
            next_rsp
        },
    );
    frame[FUNCTION_TABLE..FUNCTION_TABLE + 8].copy_from_slice(&entry.to_le_bytes());
    // No kernel callback frames or recovered argument values are modeled.
    frame[64..80].fill(0);
    frame[88..152].fill(0);
    frame[152..].fill(0);
    frame[208..216].copy_from_slice(&high.to_le_bytes());
    frame[216..224].copy_from_slice(&low.to_le_bytes());
    exceptions::store_registers(memory, context_address, &ctx).map_err(|_| ERROR_NOACCESS)?;
    memory
        .write_bytes(frame_address, &frame)
        .map_err(|_| ERROR_NOACCESS)?;
    Ok(has_next)
}

fn stack_walk(
    state: &ServicesState,
    args: &Win64Args,
    cpu: &CpuState,
    memory: &mut GuestMemory,
) -> Result<u64, ExitReason> {
    let teb = cpu.gs_base;
    if args.rcx as u32 != AMD64 {
        return state.fail(teb, ERROR_NOT_SUPPORTED, 0);
    }
    if !initialized(state, args.rdx) || !current_thread(state, teb, args.r8) {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    let Ok(context) = args.get(4, memory) else {
        return state.fail(teb, ERROR_NOACCESS, 0);
    };
    for index in 5..9 {
        match args.get(index, memory) {
            Ok(0) => {}
            Ok(_) => return state.fail(teb, ERROR_NOT_SUPPORTED, 0),
            Err(_) => return state.fail(teb, ERROR_NOACCESS, 0),
        }
    }
    match walk(memory, teb, args.r9, context) {
        Ok(found) => Ok(u64::from(found)),
        Err(error) => state.fail(teb, error, 0),
    }
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let s = Arc::clone(state);
    registry.register_with_status(
        "dbghelp.dll",
        "SymFunctionTableAccess64",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            if !initialized(&s, args.rcx) {
                return s.fail(cpu.gs_base, ERROR_INVALID_HANDLE, 0);
            }
            match exceptions::lookup(memory, args.rdx) {
                Ok(Some((_, entry))) => Ok(entry),
                Ok(None) => s.fail(cpu.gs_base, ERROR_INVALID_ADDRESS, 0),
                Err(_) => s.fail(cpu.gs_base, ERROR_NOACCESS, 0),
            }
        },
    );
    let s = Arc::clone(state);
    registry.register_with_status(
        "dbghelp.dll",
        "StackWalk64",
        ServiceStatus::Partial,
        move |args, cpu, memory| stack_walk(&s, args, cpu, memory),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryPermissions;

    const IMAGE: u64 = 0x140000000;
    const LOW: u64 = 0x200000;
    const HIGH: u64 = 0x201000;
    const TEB: u64 = 0x300000;
    const STRUCTS: u64 = 0x400000;
    const CONTEXT: u64 = STRUCTS + 0x200;

    #[test]
    fn walks_pe_unwind_and_leaf_frames() {
        let mut memory = GuestMemory::new();
        for (base, size, permissions) in [
            (IMAGE, 0x4000, MemoryPermissions::READ_WRITE_EXECUTE),
            (LOW, 0x1000, MemoryPermissions::READ_WRITE),
            (TEB, 0x1000, MemoryPermissions::READ_WRITE),
            (STRUCTS, 0x1000, MemoryPermissions::READ_WRITE),
        ] {
            memory.map_region(base, size, permissions).unwrap();
        }
        memory.write_u64(TEB + 8, HIGH).unwrap();
        memory.write_u64(TEB + 16, LOW).unwrap();
        // One .pdata entry for sub rsp, 0x28. Body at RVA 0x1010.
        memory
            .write_bytes(IMAGE + 0x2000, &[1, 4, 1, 0, 4, 0x42, 0, 0])
            .unwrap();
        memory.write_u32(IMAGE + 0x3000, 0x1000).unwrap();
        memory.write_u32(IMAGE + 0x3004, 0x1100).unwrap();
        memory.write_u32(IMAGE + 0x3008, 0x2000).unwrap();
        let mut headers = vec![0; 0x40 + 24 + 240];
        headers[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        headers[0x54..0x56].copy_from_slice(&240u16.to_le_bytes());
        headers[0xC4..0xC8].copy_from_slice(&16u32.to_le_bytes());
        headers[0xE0..0xE4].copy_from_slice(&0x3000u32.to_le_bytes());
        headers[0xE4..0xE8].copy_from_slice(&12u32.to_le_bytes());
        exceptions::register_exception_directory(&headers, IMAGE, 0x4000, &mut memory).unwrap();

        let rsp = LOW + 0x800;
        let pc = IMAGE + 0x1010;
        let caller = IMAGE + 0x1200;
        let grandparent = IMAGE + 0x1300;
        memory.write_u64(rsp + 0x28, caller).unwrap();
        memory.write_u64(rsp + 0x30, grandparent).unwrap();
        memory.write_u64(rsp + 0x38, 0).unwrap();
        let mut frame = [0; FRAME_SIZE];
        set_address(&mut frame, PC, pc);
        set_address(&mut frame, FRAME, rsp);
        set_address(&mut frame, STACK, rsp);
        memory.write_bytes(STRUCTS, &frame).unwrap();
        memory
            .write_bytes(CONTEXT, &exceptions::context_bytes(&CpuState::new(pc, rsp)))
            .unwrap();

        assert_eq!(
            exceptions::lookup(&memory, pc).unwrap(),
            Some((IMAGE, IMAGE + 0x3000))
        );
        // Restrict the TIB bounds without unmapping the old stack. The raw
        // return slot remains readable but the bounded unwind must reject it.
        memory.write_u64(TEB + 8, rsp + 0x28).unwrap();
        assert_eq!(
            walk(&mut memory, TEB, STRUCTS, CONTEXT),
            Err(ERROR_INVALID_ADDRESS)
        );
        assert_eq!(memory.read_u64(STRUCTS).unwrap(), pc);
        assert_eq!(memory.read_u64(CONTEXT + 0xF8).unwrap(), pc);
        memory.write_u64(TEB + 8, HIGH).unwrap();
        memory.write_u64(STRUCTS + STACK as u64, HIGH).unwrap();
        assert_eq!(
            walk(&mut memory, TEB, STRUCTS, CONTEXT),
            Err(ERROR_INVALID_ADDRESS)
        );
        memory.write_u64(STRUCTS + STACK as u64, rsp).unwrap();
        // An invalid nonzero return is an error, and leaves outputs untouched.
        memory.write_u64(rsp + 0x28, 0x123).unwrap();
        assert_eq!(
            walk(&mut memory, TEB, STRUCTS, CONTEXT),
            Err(ERROR_INVALID_ADDRESS)
        );
        assert_eq!(memory.read_u64(STRUCTS).unwrap(), pc);
        memory.write_u64(rsp + 0x28, caller).unwrap();
        // An unused frame pointer is legal on x64. A corrupt following
        // return should not discard the caller just recovered.
        memory.write_u64(STRUCTS + FRAME as u64, 0).unwrap();
        memory.write_u64(rsp + 0x30, 0x123).unwrap();
        assert_eq!(walk(&mut memory, TEB, STRUCTS, CONTEXT), Ok(true));
        assert_eq!(memory.read_u64(STRUCTS + RETURN as u64).unwrap(), 0);
        assert_eq!(
            walk(&mut memory, TEB, STRUCTS, CONTEXT),
            Err(ERROR_INVALID_ADDRESS)
        );
        assert_eq!(memory.read_u64(STRUCTS).unwrap(), caller);
        // Restore the valid original stack and context for the positive walk.
        memory.write_u64(rsp + 0x30, grandparent).unwrap();
        memory.write_bytes(STRUCTS, &frame).unwrap();
        memory
            .write_bytes(CONTEXT, &exceptions::context_bytes(&CpuState::new(pc, rsp)))
            .unwrap();
        assert_eq!(walk(&mut memory, TEB, STRUCTS, CONTEXT), Ok(true));
        assert_eq!(memory.read_u64(STRUCTS + PC as u64).unwrap(), caller);
        assert_eq!(
            memory.read_u64(STRUCTS + RETURN as u64).unwrap(),
            grandparent
        );
        assert_eq!(memory.read_u64(CONTEXT + 0x98).unwrap(), rsp + 0x30);
        assert_eq!(memory.read_u64(CONTEXT + 0xF8).unwrap(), caller);
        assert_eq!(walk(&mut memory, TEB, STRUCTS, CONTEXT), Ok(true));
        assert_eq!(memory.read_u64(STRUCTS + PC as u64).unwrap(), grandparent);
        assert_eq!(walk(&mut memory, TEB, STRUCTS, CONTEXT), Ok(false));
        assert_eq!(memory.read_u64(STRUCTS + PC as u64).unwrap(), 0);
        assert_eq!(walk(&mut memory, TEB, STRUCTS, CONTEXT), Ok(false));
        assert_eq!(
            walk(&mut memory, TEB, 0, CONTEXT),
            Err(ERROR_INVALID_PARAMETER)
        );
    }
}
