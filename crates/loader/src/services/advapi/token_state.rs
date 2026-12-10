// SPDX-License-Identifier: GPL-3.0-or-later
//! Process-local handles and thread tokens for the synthetic guest.

use super::{security, tokens};
use crate::services::{CURRENT_PROCESS, CURRENT_THREAD, GuestObject, ServicesState};
use crate::{cpu::ExitReason, memory::GuestMemory, runtime::ServiceContext};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use xenora_security::{
    GenericMapping, ImpersonationLevel, Luid, SE_GROUP_ENABLED, SE_GROUP_ENABLED_BY_DEFAULT,
    SE_GROUP_MANDATORY, SE_GROUP_USE_FOR_DENY_ONLY, SE_PRIVILEGE_ENABLED, SE_PRIVILEGE_REMOVED,
    SE_PRIVILEGE_USED_FOR_ACCESS, SecurityToken, Sid, TOKEN_DUPLICATE, TokenError, TokenType,
};

const QUERY: u32 = 8;
const QUERY_SOURCE: u32 = 16;
const IMPERSONATE: u32 = 4;
const ADJUST_PRIVILEGES: u32 = 32;
const ADJUST_GROUPS: u32 = 64;
const ADJUST_DEFAULT: u32 = 128;
const ADJUST_SESSION: u32 = 256;
const ALL_ACCESS: u32 = 0x000f_01ff;
const MAX_HANDLES: usize = 4096;
const MAX_ENTRIES: usize = 1024;
const INVALID_HANDLE: u32 = 6;
const ACCESS_DENIED: u32 = 5;
const INVALID_PARAMETER: u32 = 87;
const INSUFFICIENT_BUFFER: u32 = 122;
const NO_TOKEN: u32 = 1008;
const NOT_ALL_ASSIGNED: u32 = 1300;
const BAD_IMPERSONATION_LEVEL: u32 = 1346;
const NOACCESS: u32 = 998;
const NOT_SUPPORTED: u32 = 50;

type Outcome = Result<u64, ExitReason>;
type SharedToken = Arc<Mutex<SecurityToken>>;

#[derive(Clone)]
struct Entry {
    value: SharedToken,
    rights: u32,
}

#[derive(Default)]
pub(crate) struct TokenState {
    sequence: u32,
    primary: Option<SharedToken>,
    handles: BTreeMap<u64, Entry>,
    impersonation: BTreeMap<u64, SharedToken>,
}

impl TokenState {
    fn next_id(&mut self, pid: u32) -> Result<Luid, u32> {
        self.sequence = self.sequence.checked_add(1).ok_or(8u32)?;
        Ok(Luid::from_raw(
            (u64::from(pid) << 32) | u64::from(self.sequence),
        ))
    }

    fn primary(&mut self, pid: u32) -> Result<SharedToken, u32> {
        if let Some(token) = &self.primary {
            return Ok(token.clone());
        }
        let id = self.next_id(pid)?;
        let token = Arc::new(Mutex::new(SecurityToken::synthetic(id)));
        self.primary = Some(token.clone());
        Ok(token)
    }

    fn get(&self, handle: u64, rights: u32) -> Result<Entry, u32> {
        let entry = self.handles.get(&handle).ok_or(INVALID_HANDLE)?;
        if entry.rights & rights != rights {
            return Err(ACCESS_DENIED);
        }
        Ok(entry.clone())
    }

    fn effective(&mut self, pid: u32, teb: u64) -> Result<SharedToken, u32> {
        match self.impersonation.get(&teb) {
            Some(token) => Ok(token.clone()),
            None => self.primary(pid),
        }
    }

    fn insert(&mut self, pid: u32, value: SharedToken, rights: u32) -> Result<u64, u32> {
        if self.handles.len() >= MAX_HANDLES {
            return Err(8);
        }
        let id = self.next_id(pid)?.to_raw();
        let handle = 0x8000_0000_0000_0000 | id;
        self.handles.insert(handle, Entry { value, rights });
        Ok(handle)
    }

    #[allow(clippy::too_many_arguments)] // Shared guest handle adapter.
    pub(crate) fn duplicate_handle(
        &mut self,
        pid: u32,
        handle: u64,
        desired: u32,
        same_access: bool,
        memory: &mut GuestMemory,
        output: u64,
    ) -> Option<Result<(), u32>> {
        let entry = self.handles.get(&handle)?.clone();
        Some((|| {
            let rights = if same_access { entry.rights } else { desired };
            if rights & !entry.rights != 0 {
                return Err(ACCESS_DENIED);
            }
            if output == 0 || memory.check_write(output, 8).is_err() {
                return Err(NOACCESS);
            }
            let result = self.insert(pid, entry.value, rights)?;
            if memory.write_u64(output, result).is_err() {
                self.close(result);
                return Err(NOACCESS);
            }
            Ok(())
        })())
    }

    pub(crate) fn close(&mut self, handle: u64) -> bool {
        self.handles.remove(&handle).is_some()
    }

    pub(crate) fn retire_thread(&mut self, teb: u64) {
        self.impersonation.remove(&teb);
    }
}

fn token_error(error: TokenError) -> u32 {
    match error {
        TokenError::AccessDenied => ACCESS_DENIED,
        TokenError::BadImpersonationLevel => BAD_IMPERSONATION_LEVEL,
        TokenError::InvalidParameter => INVALID_PARAMETER,
        TokenError::PrivilegeNotHeld => 1314,
        TokenError::Unsupported => NOT_SUPPORTED,
    }
}

fn failure(context: &ServiceContext<'_>, error: u32) -> Outcome {
    context.state.fail(context.teb, error, 0)
}

fn desired_rights(desired: u64) -> Result<u32, u32> {
    let desired = desired as u32;
    if desired == 0x0200_0000 {
        return Ok(ALL_ACCESS);
    }
    if desired & !ALL_ACCESS != 0 {
        return Err(ACCESS_DENIED);
    }
    Ok(desired)
}

fn level(raw: u64) -> Result<ImpersonationLevel, u32> {
    match raw as u32 {
        0 => Ok(ImpersonationLevel::Anonymous),
        1 => Ok(ImpersonationLevel::Identification),
        2 => Ok(ImpersonationLevel::Impersonation),
        3 => Ok(ImpersonationLevel::Delegation),
        _ => Err(BAD_IMPERSONATION_LEVEL),
    }
}

fn publish(
    context: &mut ServiceContext<'_>,
    value: SharedToken,
    rights: u32,
    output: u64,
) -> Outcome {
    if output == 0 || context.memory.check_write(output, 8).is_err() {
        return failure(context, NOACCESS);
    }
    let result = context
        .state
        .security_tokens
        .lock()
        .expect("guest tokens")
        .insert(context.state.process_id, value, rights);
    let handle = match result {
        Ok(handle) => handle,
        Err(error) => return failure(context, error),
    };
    context
        .memory
        .write_u64(output, handle)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

fn entry(context: &ServiceContext<'_>, handle: u64, rights: u32) -> Result<Entry, u32> {
    context
        .state
        .security_tokens
        .lock()
        .expect("guest tokens")
        .get(handle, rights)
}

fn thread_for_handle(
    state: &ServicesState,
    teb: u64,
    handle: u64,
    rights: u32,
) -> Result<u64, u32> {
    if handle == CURRENT_THREAD {
        return Ok(teb);
    }
    let objects = state.objects.lock().expect("guest objects");
    match objects.owned_handle(handle, state.process_id) {
        Some(GuestObject::Thread(access)) if access & rights != 0 => Ok(teb),
        Some(GuestObject::Waitable {
            state: object,
            access,
        }) if access & rights != 0 => {
            let object = object.lock().expect("guest thread object");
            match &*object {
                crate::services::events::Waitable::Thread {
                    id,
                    exit_code: None,
                    ..
                } => state
                    .threads
                    .lock()
                    .expect("guest thread table")
                    .threads
                    .get(id)
                    .map(|thread| thread.teb)
                    .ok_or(INVALID_HANDLE),
                _ => Err(INVALID_HANDLE),
            }
        }
        Some(GuestObject::Thread(_) | GuestObject::Waitable { .. }) => Err(ACCESS_DENIED),
        _ => Err(INVALID_HANDLE),
    }
}

pub(crate) fn open_process_token(
    context: &mut ServiceContext<'_>,
    process: u64,
    access: u64,
    output: u64,
) -> Outcome {
    let rights = match desired_rights(access) {
        Ok(rights) => rights,
        Err(error) => return failure(context, error),
    };
    if process != CURRENT_PROCESS
        && !matches!(
            context
                .state
                .objects
                .lock()
                .expect("guest objects")
                .owned_handle(process, context.state.process_id),
            Some(GuestObject::Process)
        )
    {
        return failure(context, INVALID_HANDLE);
    }
    let result = context
        .state
        .security_tokens
        .lock()
        .expect("guest tokens")
        .primary(context.state.process_id);
    match result {
        Ok(token) => publish(context, token, rights, output),
        Err(error) => failure(context, error),
    }
}

pub(crate) fn open_thread_token(
    context: &mut ServiceContext<'_>,
    thread: u64,
    access: u64,
    open_as_self: u64,
    output: u64,
) -> Outcome {
    let open_as_self = open_as_self as u32;
    let thread = match thread_for_handle(context.state, context.teb, thread, 0x0840) {
        Ok(thread) => thread,
        Err(error) => return failure(context, error),
    };
    let rights = match desired_rights(access) {
        Ok(rights) => rights,
        Err(error) => return failure(context, error),
    };
    let value = context
        .state
        .security_tokens
        .lock()
        .expect("guest tokens")
        .impersonation
        .get(&thread)
        .cloned();
    let Some(value) = value else {
        return failure(context, NO_TOKEN);
    };
    if value.lock().expect("guest token").impersonation_level == ImpersonationLevel::Anonymous {
        return failure(context, 1347);
    }
    if open_as_self == 0 {
        let caller = context.teb;
        let current = context
            .state
            .security_tokens
            .lock()
            .expect("guest tokens")
            .impersonation
            .get(&caller)
            .cloned();
        if current.is_some_and(|token| {
            token.lock().expect("guest token").impersonation_level
                < ImpersonationLevel::Impersonation
        }) {
            return failure(context, ACCESS_DENIED);
        }
    }
    publish(context, value, rights, output)
}

pub(crate) fn duplicate_token(
    context: &mut ServiceContext<'_>,
    handle: u64,
    impersonation: u64,
    output: u64,
) -> Outcome {
    let result = (|| {
        let entry = entry(context, handle, TOKEN_DUPLICATE)?;
        let level = level(impersonation)?;
        let id = context
            .state
            .security_tokens
            .lock()
            .expect("guest tokens")
            .next_id(context.state.process_id)?;
        let token = entry
            .value
            .lock()
            .expect("guest token")
            .duplicate(entry.rights, id, TokenType::Impersonation, level)
            .map_err(token_error)?;
        Ok(token)
    })();
    match result {
        Ok(token) => publish(
            context,
            Arc::new(Mutex::new(token)),
            QUERY | IMPERSONATE,
            output,
        ),
        Err(error) => failure(context, error),
    }
}

pub(crate) fn duplicate_token_ex(
    context: &mut ServiceContext<'_>,
    handle: u64,
    access: u64,
    attributes: u64,
    impersonation: u64,
    kind: u64,
    output: u64,
) -> Outcome {
    if attributes != 0 {
        return failure(context, NOT_SUPPORTED);
    }
    let result = (|| {
        let entry = entry(context, handle, TOKEN_DUPLICATE)?;
        let rights = if access == 0 {
            entry.rights
        } else {
            desired_rights(access)?
        };
        if rights & !entry.rights != 0 {
            return Err(ACCESS_DENIED);
        }
        let kind = match kind as u32 {
            1 => TokenType::Primary,
            2 => TokenType::Impersonation,
            _ => return Err(INVALID_PARAMETER),
        };
        let impersonation = level(impersonation)?;
        let id = context
            .state
            .security_tokens
            .lock()
            .expect("guest tokens")
            .next_id(context.state.process_id)?;
        let token = entry
            .value
            .lock()
            .expect("guest token")
            .duplicate(entry.rights, id, kind, impersonation)
            .map_err(token_error)?;
        Ok((token, rights))
    })();
    match result {
        Ok((token, rights)) => publish(context, Arc::new(Mutex::new(token)), rights, output),
        Err(error) => failure(context, error),
    }
}

fn sorted_sids(memory: &GuestMemory, count: u64, input: u64) -> Result<Vec<Sid>, u32> {
    let count = count as u32 as usize;
    if count > MAX_ENTRIES || (count != 0 && input == 0) {
        return Err(INVALID_PARAMETER);
    }
    (0..count)
        .map(|i| {
            let address = input.checked_add((i * 16) as u64).ok_or(NOACCESS)?;
            let sid = memory.read_u64(address).map_err(|_| NOACCESS)?;
            memory
                .read_u32(address.checked_add(8).ok_or(NOACCESS)?)
                .map_err(|_| NOACCESS)?;
            security::read_sid(memory, sid).ok_or(1337)
        })
        .collect()
}

fn privileges(memory: &GuestMemory, count: usize, input: u64) -> Result<Vec<(Luid, u32)>, u32> {
    if count > MAX_ENTRIES || (count != 0 && input == 0) {
        return Err(INVALID_PARAMETER);
    }
    (0..count)
        .map(|i| {
            let address = input.checked_add((i * 12) as u64).ok_or(NOACCESS)?;
            let luid = memory.read_u64(address).map_err(|_| NOACCESS)?;
            let attributes = memory
                .read_u32(address.checked_add(8).ok_or(NOACCESS)?)
                .map_err(|_| NOACCESS)?;
            Ok((Luid::from_raw(luid), attributes))
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn create_restricted_token(
    context: &mut ServiceContext<'_>,
    handle: u64,
    flags: u64,
    disable_count: u64,
    disable: u64,
    delete_count: u64,
    delete: u64,
    restricted_count: u64,
    restricted: u64,
    output: u64,
) -> Outcome {
    let result = (|| {
        let entry = entry(context, handle, TOKEN_DUPLICATE)?;
        let disable = sorted_sids(context.memory, disable_count, disable)?;
        let delete = privileges(context.memory, delete_count as u32 as usize, delete)?
            .into_iter()
            .map(|(luid, _)| luid)
            .collect::<Vec<_>>();
        let restrict = sorted_sids(context.memory, restricted_count, restricted)?;
        let id = context
            .state
            .security_tokens
            .lock()
            .expect("guest tokens")
            .next_id(context.state.process_id)?;
        let token = entry
            .value
            .lock()
            .expect("guest token")
            .create_restricted(entry.rights, id, flags as u32, &disable, &delete, &restrict)
            .map_err(token_error)?;
        Ok((token, entry.rights))
    })();
    match result {
        Ok((token, rights)) => publish(context, Arc::new(Mutex::new(token)), rights, output),
        Err(error) => failure(context, error),
    }
}

pub(crate) fn is_token_restricted(context: &mut ServiceContext<'_>, handle: u64) -> Outcome {
    match entry(context, handle, QUERY) {
        Ok(entry) => Ok(u64::from(
            entry.value.lock().expect("guest token").is_restricted(),
        )),
        Err(error) => failure(context, error),
    }
}

pub(crate) fn get_token_information(
    context: &mut ServiceContext<'_>,
    handle: u64,
    class: u64,
    output: u64,
    length: u64,
    ret: u64,
) -> Outcome {
    let entry = match entry(
        context,
        handle,
        if class as u32 == 7 {
            QUERY_SOURCE
        } else {
            QUERY
        },
    ) {
        Ok(entry) => entry,
        Err(error) => return failure(context, error),
    };
    if ret == 0 || context.memory.check_write(ret, 4).is_err() {
        return failure(context, NOACCESS);
    }
    let record = match tokens::encode_information(
        &entry.value.lock().expect("guest token"),
        class as u32,
        output,
    ) {
        Ok(record) => record,
        Err(error) => return failure(context, error),
    };
    let needed = record.len() as u32;
    if (length as u32) < needed {
        context
            .memory
            .write_u32(ret, needed)
            .map_err(ExitReason::MemoryFault)?;
        return failure(context, INSUFFICIENT_BUFFER);
    }
    if output == 0 {
        return failure(context, NOACCESS);
    }
    context
        .memory
        .check_write(output, record.len())
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_bytes(output, &record)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_u32(ret, needed)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(crate) fn set_token_information(
    context: &mut ServiceContext<'_>,
    handle: u64,
    class: u64,
    input: u64,
    length: u64,
) -> Outcome {
    let class = class as u32;
    let length = length as u32;
    let right = if class == 12 {
        ADJUST_SESSION
    } else {
        ADJUST_DEFAULT
    };
    let entry = match entry(context, handle, right) {
        Ok(entry) => entry,
        Err(error) => return failure(context, error),
    };
    let id = match context
        .state
        .security_tokens
        .lock()
        .expect("guest tokens")
        .next_id(context.state.process_id)
    {
        Ok(id) => id,
        Err(error) => return failure(context, error),
    };
    let mut token = entry.value.lock().expect("guest token");
    let result = (|| {
        if input == 0 {
            return Err(INVALID_PARAMETER);
        }
        match class {
            4 | 5 if length >= 8 => {
                let pointer = context.memory.read_u64(input).map_err(|_| NOACCESS)?;
                let sid = security::read_sid(context.memory, pointer).ok_or(1337u32)?;
                if class == 4 {
                    use xenora_security::SE_GROUP_OWNER;
                    let eligible = token.user == sid
                        || token.groups.iter().any(|group| {
                            group.sid == sid
                                && group.attributes & SE_GROUP_OWNER != 0
                                && group.attributes & SE_GROUP_USE_FOR_DENY_ONLY == 0
                        });
                    if !eligible {
                        return Err(1307); // ERROR_INVALID_OWNER
                    }
                    token.owner = sid;
                } else {
                    if !token.groups.iter().any(|group| group.sid == sid) {
                        return Err(1308); // ERROR_INVALID_PRIMARY_GROUP
                    }
                    token.primary_group = sid;
                }
            }
            6 if length >= 8 => {
                let pointer = context.memory.read_u64(input).map_err(|_| NOACCESS)?;
                token.default_dacl = if pointer == 0 {
                    None
                } else {
                    Some(security::read_acl(context.memory, pointer).ok_or(1336u32)?)
                };
            }
            12 if length >= 4 => {
                // The synthetic process has no Act As Part Of The Operating
                // System privilege, so its session cannot be reassigned.
                context.memory.read_u32(input).map_err(|_| NOACCESS)?;
                return Err(1314);
            }
            25 if length >= 16 => {
                let pointer = context.memory.read_u64(input).map_err(|_| NOACCESS)?;
                let sid = security::read_sid(context.memory, pointer).ok_or(1337u32)?;
                let attributes = context
                    .memory
                    .read_u32(input.checked_add(8).ok_or(NOACCESS)?)
                    .map_err(|_| NOACCESS)?;
                if attributes & 0x20 == 0 || attributes & !0x60 != 0 {
                    return Err(INVALID_PARAMETER);
                }
                if (length as usize) < 16 + 8 + 4 * sid.subauthorities.len() {
                    return Err(INSUFFICIENT_BUFFER);
                }
                let new_level = match (sid.authority, sid.subauthorities.as_slice()) {
                    (16, [0]) => xenora_security::IntegrityLevel::Untrusted,
                    (16, [0x1000]) => xenora_security::IntegrityLevel::Low,
                    (16, [0x2000]) => xenora_security::IntegrityLevel::Medium,
                    (16, [0x3000]) => xenora_security::IntegrityLevel::High,
                    (16, [0x4000]) => xenora_security::IntegrityLevel::System,
                    _ => return Err(INVALID_PARAMETER),
                };
                if new_level > token.integrity_level {
                    return Err(ACCESS_DENIED);
                }
                token.integrity_level = new_level;
            }
            4 | 5 | 6 | 12 | 25 => return Err(INSUFFICIENT_BUFFER),
            _ => return Err(NOT_SUPPORTED),
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            token.modified_id = id;
            Ok(1)
        }
        Err(error) => failure(context, error),
    }
}

pub(crate) fn check_token_membership(
    context: &mut ServiceContext<'_>,
    handle: u64,
    sid: u64,
    output: u64,
) -> Outcome {
    let Some(sid) = security::read_sid(context.memory, sid) else {
        return failure(context, INVALID_PARAMETER);
    };
    if output == 0 || context.memory.check_write(output, 4).is_err() {
        return failure(context, NOACCESS);
    }
    let value = if handle == 0 {
        context
            .state
            .security_tokens
            .lock()
            .expect("guest tokens")
            .effective(context.state.process_id, context.teb)
    } else {
        entry(context, handle, QUERY).map(|entry| entry.value)
    };
    match value {
        Ok(value) => {
            let value = value.lock().expect("guest token");
            if handle != 0 && value.token_type != TokenType::Impersonation {
                return failure(context, 1349);
            }
            context
                .memory
                .write_u32(output, u32::from(value.is_member(&sid)))
                .map_err(ExitReason::MemoryFault)?;
            Ok(1)
        }
        Err(error) => failure(context, error),
    }
}

pub(crate) fn set_thread_token(
    context: &mut ServiceContext<'_>,
    thread_pointer: u64,
    handle: u64,
) -> Outcome {
    let thread = if thread_pointer == 0 {
        CURRENT_THREAD
    } else {
        match context.memory.read_u64(thread_pointer) {
            Ok(handle) => handle,
            Err(_) => return failure(context, NOACCESS),
        }
    };
    let thread = match thread_for_handle(context.state, context.teb, thread, 0x80) {
        Ok(thread) => thread,
        Err(error) => return failure(context, error),
    };
    let mut table = context.state.security_tokens.lock().expect("guest tokens");
    if handle == 0 {
        table.impersonation.remove(&thread);
        return Ok(1);
    }
    let entry = match table.get(handle, IMPERSONATE) {
        Ok(entry) => entry,
        Err(error) => return failure(context, error),
    };
    if entry.value.lock().expect("guest token").token_type != TokenType::Impersonation {
        return failure(context, 1349);
    }
    table.impersonation.insert(thread, entry.value);
    Ok(1)
}

pub(crate) fn revert_to_self(context: &mut ServiceContext<'_>) -> Outcome {
    set_thread_token(context, 0, 0)
}

pub(crate) fn impersonate_self(context: &mut ServiceContext<'_>, impersonation: u64) -> Outcome {
    let thread = context.teb;
    let result = (|| {
        let level = level(impersonation)?;
        let mut table = context.state.security_tokens.lock().expect("guest tokens");
        let primary = table.primary(context.state.process_id)?;
        let id = table.next_id(context.state.process_id)?;
        let token = primary
            .lock()
            .expect("guest token")
            .duplicate(TOKEN_DUPLICATE, id, TokenType::Impersonation, level)
            .map_err(token_error)?;
        table
            .impersonation
            .insert(thread, Arc::new(Mutex::new(token)));
        Ok(())
    })();
    match result {
        Ok(()) => Ok(1),
        Err(error) => failure(context, error),
    }
}

pub(crate) fn impersonate_logged_on_user(context: &mut ServiceContext<'_>, handle: u64) -> Outcome {
    let thread = context.teb;
    let result = (|| {
        let mut table = context.state.security_tokens.lock().expect("guest tokens");
        let entry = table.get(handle, QUERY)?;
        let token = entry.value.lock().expect("guest token");
        if token.token_type == TokenType::Impersonation {
            if entry.rights & IMPERSONATE == 0
                || token.impersonation_level < ImpersonationLevel::Impersonation
            {
                return Err(ACCESS_DENIED);
            }
            drop(token);
            table.impersonation.insert(thread, entry.value);
        } else {
            let id = table.next_id(context.state.process_id)?;
            let token = token
                .duplicate(
                    entry.rights,
                    id,
                    TokenType::Impersonation,
                    ImpersonationLevel::Impersonation,
                )
                .map_err(token_error)?;
            table
                .impersonation
                .insert(thread, Arc::new(Mutex::new(token)));
        }
        Ok(())
    })();
    match result {
        Ok(()) => Ok(1),
        Err(error) => failure(context, error),
    }
}

pub(crate) fn adjust_token_privileges(
    context: &mut ServiceContext<'_>,
    handle: u64,
    disable_all: u64,
    input: u64,
    length: u64,
    previous: u64,
    ret: u64,
) -> Outcome {
    let disable_all = disable_all as u32;
    let length = length as u32;
    let entry = match entry(
        context,
        handle,
        ADJUST_PRIVILEGES | if previous != 0 { QUERY } else { 0 },
    ) {
        Ok(entry) => entry,
        Err(error) => return failure(context, error),
    };
    let result = (|| {
        let new = if disable_all != 0 {
            Vec::new()
        } else {
            let count = context.memory.read_u32(input).map_err(|_| NOACCESS)?;
            privileges(
                context.memory,
                count as usize,
                input.checked_add(4).ok_or(NOACCESS)?,
            )?
        };
        let id = context
            .state
            .security_tokens
            .lock()
            .expect("guest tokens")
            .next_id(context.state.process_id)?;
        let mut token = entry.value.lock().expect("guest token");
        let mut next = token.privileges.clone();
        let mut changes = Vec::new();
        let mut missing = false;
        if disable_all != 0 {
            for p in &mut next {
                if p.attributes & SE_PRIVILEGE_ENABLED != 0 {
                    changes.push((p.luid, p.attributes));
                    p.attributes &= !SE_PRIVILEGE_ENABLED;
                }
            }
        } else {
            for (luid, attributes) in new {
                if attributes
                    & !(SE_PRIVILEGE_ENABLED
                        | SE_PRIVILEGE_REMOVED
                        | xenora_security::SE_PRIVILEGE_ENABLED_BY_DEFAULT)
                    != 0
                {
                    return Err(INVALID_PARAMETER);
                }
                let Some(position) = next.iter().position(|p| p.luid == luid) else {
                    missing = true;
                    continue;
                };
                let p = &mut next[position];
                if attributes & SE_PRIVILEGE_REMOVED != 0 {
                    next.remove(position);
                } else {
                    let changed = (p.attributes & !SE_PRIVILEGE_ENABLED)
                        | (attributes & SE_PRIVILEGE_ENABLED);
                    if changed != p.attributes {
                        if !changes.iter().any(|(previous, _)| *previous == luid) {
                            changes.push((luid, p.attributes));
                        }
                        p.attributes = changed;
                    }
                }
            }
        }
        let mut record = (changes.len() as u32).to_le_bytes().to_vec();
        for (luid, attributes) in changes {
            record.extend_from_slice(&luid.to_raw().to_le_bytes());
            record.extend_from_slice(&attributes.to_le_bytes());
        }
        if previous != 0 {
            if ret == 0 || context.memory.check_write(ret, 4).is_err() {
                return Err(NOACCESS);
            }
            context
                .memory
                .write_u32(ret, record.len() as u32)
                .map_err(|_| NOACCESS)?;
            if (length as usize) < record.len() {
                return Err(INSUFFICIENT_BUFFER);
            }
            if context.memory.check_write(previous, record.len()).is_err() {
                return Err(NOACCESS);
            }
            context
                .memory
                .write_bytes(previous, &record)
                .map_err(|_| NOACCESS)?;
        }
        if token.privileges != next {
            token.privileges = next;
            token.modified_id = id;
        }
        Ok(missing)
    })();
    match result {
        Ok(missing) => {
            context
                .state
                .fail(context.teb, if missing { NOT_ALL_ASSIGNED } else { 0 }, 1)
        }
        Err(error) => failure(context, error),
    }
}

pub(crate) fn adjust_token_groups(
    context: &mut ServiceContext<'_>,
    handle: u64,
    reset: u64,
    input: u64,
    length: u64,
    previous: u64,
    ret: u64,
) -> Outcome {
    let reset = reset as u32;
    let length = length as u32;
    let entry = match entry(
        context,
        handle,
        ADJUST_GROUPS | if previous != 0 { QUERY } else { 0 },
    ) {
        Ok(entry) => entry,
        Err(error) => return failure(context, error),
    };
    let result = (|| {
        let id = context
            .state
            .security_tokens
            .lock()
            .expect("guest tokens")
            .next_id(context.state.process_id)?;
        let mut token = entry.value.lock().expect("guest token");
        let mut next = token.groups.clone();
        let mut changed = Vec::new();
        let mut missing = false;
        let requests = if reset != 0 {
            next.iter()
                .map(|g| {
                    (
                        g.sid.clone(),
                        if g.attributes & SE_GROUP_ENABLED_BY_DEFAULT != 0 {
                            SE_GROUP_ENABLED
                        } else {
                            0
                        },
                    )
                })
                .collect::<Vec<_>>()
        } else {
            let count = context.memory.read_u32(input).map_err(|_| NOACCESS)? as usize;
            let base = input.checked_add(8).ok_or(NOACCESS)?;
            let sids = sorted_sids(context.memory, count as u64, base)?;
            sids.into_iter()
                .enumerate()
                .map(|(i, sid)| {
                    let attr = context
                        .memory
                        .read_u32(base + (i * 16 + 8) as u64)
                        .map_err(|_| NOACCESS)?;
                    Ok((sid, attr))
                })
                .collect::<Result<Vec<_>, u32>>()?
        };
        for (sid, attributes) in requests {
            let Some(g) = next.iter_mut().find(|g| g.sid == sid) else {
                missing = true;
                continue;
            };
            let enable = attributes & SE_GROUP_ENABLED != 0;
            if enable == (g.attributes & SE_GROUP_ENABLED != 0) {
                continue;
            }
            if !enable && g.attributes & SE_GROUP_MANDATORY != 0 {
                return Err(1310);
            }
            if enable && g.attributes & SE_GROUP_USE_FOR_DENY_ONLY != 0 {
                return Err(629);
            }
            let attr = (g.attributes & !SE_GROUP_ENABLED) | (attributes & SE_GROUP_ENABLED);
            if attr != g.attributes {
                if !changed
                    .iter()
                    .any(|prior: &xenora_security::SidAndAttributes| prior.sid == sid)
                {
                    changed.push(g.clone());
                }
                g.attributes = attr;
            }
        }
        if previous != 0 {
            let mut prior = token.clone();
            prior.groups = changed;
            let record = tokens::encode_information(&prior, 2, previous)?;
            if ret == 0 || context.memory.check_write(ret, 4).is_err() {
                return Err(NOACCESS);
            }
            context
                .memory
                .write_u32(ret, record.len() as u32)
                .map_err(|_| NOACCESS)?;
            if (length as usize) < record.len() {
                return Err(INSUFFICIENT_BUFFER);
            }
            context
                .memory
                .write_bytes(previous, &record)
                .map_err(|_| NOACCESS)?;
        }
        if token.groups != next {
            token.groups = next;
            token.modified_id = id;
        }
        Ok(missing)
    })();
    match result {
        Ok(missing) => {
            context
                .state
                .fail(context.teb, if missing { NOT_ALL_ASSIGNED } else { 0 }, 1)
        }
        Err(error) => failure(context, error),
    }
}

pub(crate) fn privilege_check(
    context: &mut ServiceContext<'_>,
    handle: u64,
    required: u64,
    output: u64,
) -> Outcome {
    let entry = match entry(context, handle, QUERY) {
        Ok(entry) => entry,
        Err(error) => return failure(context, error),
    };
    let result = (|| {
        let count = context.memory.read_u32(required).map_err(|_| NOACCESS)? as usize;
        let control = context
            .memory
            .read_u32(required.checked_add(4).ok_or(NOACCESS)?)
            .map_err(|_| NOACCESS)?;
        let list = privileges(
            context.memory,
            count,
            required.checked_add(8).ok_or(NOACCESS)?,
        )?;
        if output == 0
            || context.memory.check_write(output, 4).is_err()
            || context
                .memory
                .check_write(required, 8 + count * 12)
                .is_err()
        {
            return Err(NOACCESS);
        }
        let token = entry.value.lock().expect("guest token");
        if control & !1 != 0 {
            return Err(INVALID_PARAMETER);
        }
        if token.token_type != TokenType::Impersonation {
            return Err(1349);
        }
        if token.impersonation_level < ImpersonationLevel::Identification {
            return Err(BAD_IMPERSONATION_LEVEL);
        }
        let mut matched = 0;
        for (i, (luid, attr)) in list.iter().enumerate() {
            let used = token.has_privilege(*luid);
            matched += usize::from(used);
            let attr = (*attr & !SE_PRIVILEGE_USED_FOR_ACCESS)
                | if used {
                    SE_PRIVILEGE_USED_FOR_ACCESS
                } else {
                    0
                };
            context
                .memory
                .write_u32(required + 16 + 12 * i as u64, attr)
                .map_err(|_| NOACCESS)?;
        }
        let valid = if control & 1 != 0 {
            matched == count
        } else {
            matched != 0
        };
        context
            .memory
            .write_u32(output, u32::from(valid))
            .map_err(|_| NOACCESS)?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(1),
        Err(error) => failure(context, error),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn access_check(
    context: &mut ServiceContext<'_>,
    descriptor: u64,
    handle: u64,
    desired: u64,
    mapping: u64,
    privilege_set: u64,
    privilege_length: u64,
    granted: u64,
    status: u64,
) -> Outcome {
    let entry = match entry(context, handle, QUERY) {
        Ok(entry) => entry,
        Err(error) => return failure(context, error),
    };
    let result = (|| {
        let descriptor = security::read_descriptor(context.memory, descriptor).ok_or(1338u32)?;
        if descriptor.owner.is_none() || descriptor.group.is_none() {
            return Err(1338);
        }
        if desired as u32 & 0xf000_0000 != 0 {
            return Err(1360);
        }
        let mut bytes = [0u8; 16];
        context
            .memory
            .read_bytes(mapping, &mut bytes)
            .map_err(|_| NOACCESS)?;
        let read = |i| u32::from_le_bytes(bytes[i..i + 4].try_into().expect("mapping field"));
        let mapping = GenericMapping {
            generic_read: read(0),
            generic_write: read(4),
            generic_execute: read(8),
            generic_all: read(12),
        };
        let decision = xenora_security::access_check(
            &entry.value.lock().expect("guest token"),
            &descriptor,
            desired as u32,
            mapping,
        )
        .map_err(token_error)?;
        let mut record = (decision.privileges_used.len() as u32)
            .to_le_bytes()
            .to_vec();
        record.extend_from_slice(&0u32.to_le_bytes());
        for luid in decision.privileges_used {
            record.extend_from_slice(&luid.to_raw().to_le_bytes());
            record.extend_from_slice(&SE_PRIVILEGE_USED_FOR_ACCESS.to_le_bytes());
        }
        let length = context
            .memory
            .read_u32(privilege_length)
            .map_err(|_| NOACCESS)? as usize;
        if privilege_length == 0 || context.memory.check_write(privilege_length, 4).is_err() {
            return Err(NOACCESS);
        }
        if length < record.len() || privilege_set == 0 {
            context
                .memory
                .write_u32(privilege_length, record.len() as u32)
                .map_err(|_| NOACCESS)?;
            return Err(INSUFFICIENT_BUFFER);
        }
        for (address, bytes) in [(privilege_set, record.len()), (granted, 4), (status, 4)] {
            if address == 0 || context.memory.check_write(address, bytes).is_err() {
                return Err(NOACCESS);
            }
        }
        context
            .memory
            .write_bytes(privilege_set, &record)
            .map_err(|_| NOACCESS)?;
        context
            .memory
            .write_u32(privilege_length, record.len() as u32)
            .map_err(|_| NOACCESS)?;
        context
            .memory
            .write_u32(granted, decision.granted_access)
            .map_err(|_| NOACCESS)?;
        context
            .memory
            .write_u32(status, u32::from(decision.access_status))
            .map_err(|_| NOACCESS)?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(1),
        Err(error) => failure(context, error),
    }
}

pub(crate) fn safer_token(context: &mut ServiceContext<'_>, source: u64, output: u64) -> Outcome {
    // The bounded SAFER level service preserves the existing identity model.
    let result = (|| {
        let mut table = context.state.security_tokens.lock().expect("guest tokens");
        if source == 0 {
            Ok((table.primary(context.state.process_id)?, ALL_ACCESS))
        } else {
            let entry = table.get(source, TOKEN_DUPLICATE)?;
            Ok((entry.value, entry.rights))
        }
    })();
    match result {
        Ok((token, rights)) => publish(context, token, rights, output),
        Err(error) => failure(context, error),
    }
}
