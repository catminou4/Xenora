// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded DXVA2 Direct3D 9 device manager without video acceleration.
//! https://learn.microsoft.com/en-us/windows/win32/medfound/direct3d-device-manager
use super::*;

const E_INVALIDARG: u64 = 0x8007_0057;
const E_HANDLE: u64 = 0x8007_0006;
const DXVA2_E_NOT_INITIALIZED: u64 = 0x8004_1000;
const DXVA2_E_NEW_VIDEO_DEVICE: u64 = 0x8004_1001;
const DXVA2_E_VIDEO_DEVICE_LOCKED: u64 = 0x8004_1002;
const DXVA2_E_NOT_AVAILABLE: u64 = 0x8004_1003;
const MAX_HANDLES: usize = 256;

struct DeviceHandle {
    generation: u64,
    saved_state: Option<Pipeline>,
}
pub(super) struct Manager {
    pub(super) device: Option<u64>,
    token: u32,
    generation: u64,
    next_handle: u32,
    handles: BTreeMap<u64, DeviceHandle>,
    locked: Option<u64>,
}
impl Manager {
    fn new(token: u32) -> Self {
        Self {
            device: None,
            token,
            generation: 0,
            next_handle: 0,
            handles: BTreeMap::new(),
            locked: None,
        }
    }
    pub(super) fn references(&self) -> Vec<u64> {
        let mut references: Vec<u64> = self.device.into_iter().collect();
        for handle in self.handles.values() {
            if let Some(state) = &handle.saved_state {
                references.extend(state.references());
            }
        }
        references
    }
    fn check(&self, handle: u64) -> Hr<&DeviceHandle> {
        if self.device.is_none() {
            return Err(DXVA2_E_NOT_INITIALIZED);
        }
        let entry = self.handles.get(&handle).ok_or(E_HANDLE)?;
        if entry.generation != self.generation {
            return Err(DXVA2_E_NEW_VIDEO_DEVICE);
        }
        Ok(entry)
    }
    fn open(&mut self) -> Hr<u64> {
        if self.device.is_none() {
            return Err(DXVA2_E_NOT_INITIALIZED);
        }
        if self.handles.len() >= MAX_HANDLES {
            return Err(D3DERR_OUTOFVIDEOMEMORY);
        }
        self.next_handle = self
            .next_handle
            .checked_add(1)
            .ok_or(D3DERR_OUTOFVIDEOMEMORY)?;
        let handle = (u64::from(self.token) << 32) | u64::from(self.next_handle);
        self.handles.insert(
            handle,
            DeviceHandle {
                generation: self.generation,
                saved_state: None,
            },
        );
        Ok(handle)
    }
}
fn manager(d: &D3d9, id: u64) -> Hr<&Manager> {
    match &d.object(id)?.kind {
        Kind::Manager(m) => Ok(m),
        _ => Err(D3DERR_INVALIDCALL),
    }
}
fn manager_mut(d: &mut D3d9, id: u64) -> Hr<&mut Manager> {
    match &mut d.object_mut(id)?.kind {
        Kind::Manager(m) => Ok(m),
        _ => Err(D3DERR_INVALIDCALL),
    }
}
pub(super) fn invoke(
    d: &mut D3d9,
    id: u64,
    method: &str,
    args: &Win64Args,
    memory: &mut GuestMemory,
) -> Hr<u64> {
    match method {
        "ResetDevice" => {
            if manager(d, id)?.token != args.r8 as u32 {
                return Err(E_INVALIDARG);
            }
            d.device(args.rdx)?;
            let m = manager_mut(d, id)?;
            m.generation = m.generation.checked_add(1).ok_or(D3DERR_OUTOFVIDEOMEMORY)?;
            m.device = Some(args.rdx);
            m.locked = None;
            for handle in m.handles.values_mut() {
                handle.saved_state = None;
            }
            Ok(S_OK)
        }
        "OpenDeviceHandle" => {
            if args.rdx == 0 || !memory.can_write(args.rdx, 8) {
                return Err(E_POINTER);
            }
            let handle = manager_mut(d, id)?.open()?;
            ptr(memory, args.rdx, handle)?;
            Ok(S_OK)
        }
        "CloseDeviceHandle" => {
            let m = manager_mut(d, id)?;
            if m.locked == Some(args.rdx) {
                return Err(E_INVALIDARG);
            }
            m.handles.remove(&args.rdx).ok_or(E_HANDLE)?;
            Ok(S_OK)
        }
        "TestDevice" => {
            manager(d, id)?.check(args.rdx)?;
            Ok(S_OK)
        }
        "LockDevice" => {
            if args.r8 == 0 || !memory.can_write(args.r8, 8) {
                return Err(E_POINTER);
            }
            ptr(memory, args.r8, 0)?;
            let m = manager(d, id)?;
            let entry = m.check(args.rdx)?;
            // The guest service executes synchronously without a parallel lock waiter.
            // Even a blocking request returns the lock error when already held.
            if m.locked.is_some() {
                return Err(DXVA2_E_VIDEO_DEVICE_LOCKED);
            }
            let device = m.device.ok_or(DXVA2_E_NOT_INITIALIZED)?;
            let saved_state = entry.saved_state.clone();
            d.return_ref(memory, args.r8, Some(device))?;
            if let Some(snapshot) = saved_state {
                d.device_mut(device)?.pipeline = snapshot;
            }
            manager_mut(d, id)?.locked = Some(args.rdx);
            Ok(S_OK)
        }
        "UnlockDevice" => {
            let m = manager(d, id)?;
            if m.locked != Some(args.rdx) {
                return Err(E_INVALIDARG);
            }
            m.check(args.rdx).map_err(|_| E_INVALIDARG)?;
            let snapshot = if args.r8 != 0 {
                Some(
                    d.device(m.device.ok_or(DXVA2_E_NOT_INITIALIZED)?)?
                        .pipeline
                        .clone(),
                )
            } else {
                None
            };
            let m = manager_mut(d, id)?;
            m.handles
                .get_mut(&args.rdx)
                .ok_or(E_INVALIDARG)?
                .saved_state = snapshot;
            m.locked = None;
            Ok(S_OK)
        }
        "GetVideoService" => {
            manager(d, id)?.check(args.rdx)?;
            ptr(memory, args.r9, 0)?;
            Err(DXVA2_E_NOT_AVAILABLE)
        }
        _ => Err(E_NOTIMPL),
    }
}

pub(crate) fn dxva2_create_direct3d_device_manager9(
    context: &mut ServiceContext<'_>,
    token_out: u64,
    manager_out: u64,
) -> Result<i32, ExitReason> {
    let result = (|| {
        if token_out == 0
            || manager_out == 0
            || !context.memory.can_write(token_out, 4)
            || !context.memory.can_write(manager_out, 8)
            || token_out.abs_diff(manager_out) < 4
            || (manager_out < token_out && token_out - manager_out < 8)
        {
            return Err(E_POINTER);
        }
        ptr(context.memory, manager_out, 0)?;
        let mut d = context.state.d3d9.lock().expect("D3D9 state");
        let token = 0xd9a2_0000 | d.allocated as u32;
        let id = d.create(
            context.memory,
            Interface::Manager,
            Kind::Manager(Manager::new(token)),
            None,
            1,
        )?;
        dword(context.memory, token_out, token)?;
        ptr(context.memory, manager_out, id)?;
        Ok(S_OK)
    })();
    Ok(result.unwrap_or_else(|e| e) as i32)
}
