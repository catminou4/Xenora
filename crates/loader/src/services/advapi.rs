// SPDX-License-Identifier: GPL-3.0-or-later

//! The cryptographic randomness and user identity of advapi32.
//!
//! The randomness is real host entropy: a simulated machine must not offer
//! predictable bytes behind an interface whose entire contract is
//! unpredictability, so the bytes come from the host's own entropy source.
//! The provider handle is a token in the process table - acquire creates
//! it, generate validates it, release destroys it - because that lifecycle
//! is the observable behavior of the API.

mod bcrypt;
pub(crate) mod lookup;
pub(crate) mod object_security;
pub(crate) mod security;
pub(crate) mod token_state;
mod tokens;

pub(crate) use bcrypt::asymmetric;
pub(crate) use bcrypt::asymmetric::{bcrypt_import_public_key, bcrypt_key_material};
pub(crate) use bcrypt::register_asym209;

pub(crate) use bcrypt::{
    CngState, bcrypt_close_algorithm_provider_typed, bcrypt_create_hash_typed,
    bcrypt_decrypt_typed, bcrypt_derive_key_pbkdf2_typed, bcrypt_destroy_hash_typed,
    bcrypt_destroy_key_typed, bcrypt_duplicate_hash_typed, bcrypt_encrypt_typed,
    bcrypt_finish_hash_typed, bcrypt_gen_random_typed, bcrypt_generate_symmetric_key_typed,
    bcrypt_get_property_typed, bcrypt_hash_data_typed, bcrypt_hash_typed,
    bcrypt_open_algorithm_provider_typed, bcrypt_set_property_typed,
};

use super::{ERROR_INVALID_HANDLE, ERROR_INVALID_PARAMETER, ServicesState};
use crate::cpu::ExitReason;
#[cfg(test)]
use crate::imports::ImportRegistry;
use std::collections::BTreeSet;
#[cfg(test)]
use std::sync::Arc;

#[cfg(test)]
const MODULE: &str = "advapi32.dll";
const MAX_RANDOM_BYTES: usize = 65_536;
const ERROR_NOT_SUPPORTED: u32 = 50;

/// The live provider tokens of the process.
#[derive(Default)]
pub(crate) struct CryptoProviders {
    next: u64,
    live: BTreeSet<u64>,
}

pub(super) fn fill_random(buffer: &mut [u8]) -> Result<(), u32> {
    use std::io::Read;
    let mut source = std::fs::File::open("/dev/urandom").map_err(|_| ERROR_NOT_SUPPORTED)?;
    source.read_exact(buffer).map_err(|_| ERROR_NOT_SUPPORTED)
}

// ---- typed cryptographic and identity services, one per catalog handler ----

/// CryptAcquireContextA creates a provider token in the process table exactly
/// as documented: the provider type must be RSA full and the flags one of the
/// documented machine-default forms, because the machine has no key
/// containers and anything but a fresh default context is honest refusal.
pub(super) fn crypt_acquire_context_a_typed(
    state: &ServicesState,
    memory: &mut crate::memory::GuestMemory,
    teb: u64,
    output: u64,
    provider_type: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    if provider_type as u32 != 1 || flags as u32 & !0xF0000000 != 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    if output == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let mut live = state
        .crypto_providers
        .lock()
        .expect("crypto provider state");
    if live.live.len() >= 64 {
        return state.fail(teb, ERROR_NOT_SUPPORTED, 0);
    }
    live.next += 4;
    let token = 0xC0DE_0000 + live.next;
    live.live.insert(token);
    memory
        .write_u64(output, token)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

/// CryptReleaseContext destroys a live provider token exactly as documented.
pub(super) fn crypt_release_context_typed(
    state: &ServicesState,
    teb: u64,
    provider: u64,
) -> Result<u64, ExitReason> {
    let mut live = state
        .crypto_providers
        .lock()
        .expect("crypto provider state");
    if !live.live.remove(&provider) {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    Ok(1)
}

/// CryptGenRandom fills the buffer with real host entropy for a live provider
/// exactly as documented: a simulated machine must not offer predictable
/// bytes behind an interface whose entire contract is unpredictability.
pub(super) fn crypt_gen_random_typed(
    state: &ServicesState,
    memory: &mut crate::memory::GuestMemory,
    teb: u64,
    provider: u64,
    length: u64,
    buffer: u64,
) -> Result<u64, ExitReason> {
    if !state
        .crypto_providers
        .lock()
        .expect("crypto provider state")
        .live
        .contains(&provider)
    {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    random_bytes_typed(state, memory, teb, length, buffer)
}

/// SystemFunction036 is RtlGenRandom, the unexported-by-name form the CRT and
/// mingw binaries call directly: no provider, just the bytes.
pub(super) fn system_function_036_typed(
    state: &ServicesState,
    memory: &mut crate::memory::GuestMemory,
    teb: u64,
    buffer: u64,
    length: u64,
) -> Result<u64, ExitReason> {
    random_bytes_typed(state, memory, teb, length, buffer)
}

fn random_bytes_typed(
    state: &ServicesState,
    memory: &mut crate::memory::GuestMemory,
    teb: u64,
    length: u64,
    buffer: u64,
) -> Result<u64, ExitReason> {
    let length = length as usize;
    if length > MAX_RANDOM_BYTES {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let mut bytes = vec![0u8; length];
    if fill_random(&mut bytes).is_err() {
        return state.fail(teb, ERROR_NOT_SUPPORTED, 0);
    }
    memory
        .write_bytes(buffer, &bytes)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

/// GetUserNameA answers the machine's one fixed user exactly as documented,
/// with its terminator included in the size contract.
pub(super) fn get_user_name_a_typed(
    state: &ServicesState,
    memory: &mut crate::memory::GuestMemory,
    teb: u64,
    buffer: u64,
    size: u64,
) -> Result<u64, ExitReason> {
    let name = b"xenora\0";
    if size == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let capacity = memory.read_u32(size).map_err(ExitReason::MemoryFault)? as usize;
    memory
        .write_u32(size, name.len() as u32)
        .map_err(ExitReason::MemoryFault)?;
    if capacity < name.len() {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    }
    memory
        .write_bytes(buffer, name)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

// SAFER level handles remain bounded and process-local. Their computed
// identity is represented by the same live guest token table as Advapi32.

/// The machine's one token handle, shared with the token surface above.
pub(super) const MACHINE_TOKEN: u64 = 0x70C0DE;
/// The machine user's SID bytes: revision 1, one sub-authority, NT
/// authority (5), RID 1000 - the layout GetTokenInformation answers.
const MACHINE_SID: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 0xE8, 0x03, 0, 0];

/// The live SAFER level handles and the level each was opened for.
#[derive(Default)]
pub(crate) struct SaferLevels {
    next: u64,
    live: std::collections::BTreeMap<u64, u32>,
}

// ---- typed SAFER level services, one per catalog handler ----

const SAFER_LEVELS: [u32; 5] = [0, 0x1000, 0x10000, 0x20000, 0x40000];

/// SaferCreateLevel validates its scope and level and remembers the level
/// under the handle it hands out exactly as documented. The scope ids are
/// USER (1) and MACHINE (2); the levels are the five documented trust steps.
#[allow(clippy::too_many_arguments)]
pub(super) fn safer_create_level_typed(
    state: &ServicesState,
    memory: &mut crate::memory::GuestMemory,
    teb: u64,
    scope: u64,
    level: u64,
    flags: u64,
    output: u64,
    reserved: u64,
) -> Result<u64, ExitReason> {
    if !(1..=2).contains(&(scope as u32))
        || !SAFER_LEVELS.contains(&(level as u32))
        || flags & !1 != 0
        || reserved != 0
        || output == 0
    {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let mut live = state.safer_levels.lock().expect("SAFER level state");
    if live.live.len() >= 64 {
        return state.fail(teb, ERROR_NOT_SUPPORTED, 0);
    }
    live.next += 4;
    let handle = 0x5AFE_0000 + live.next;
    live.live.insert(handle, level as u32);
    memory
        .write_u64(output, handle)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

/// Validate the live SAFER level before creating a guest token handle.
pub(super) fn safer_level_is_live(state: &ServicesState, level: u64) -> bool {
    state
        .safer_levels
        .lock()
        .expect("SAFER level state")
        .live
        .contains_key(&level)
}

/// SaferCloseLevel ends the handle's life exactly as documented; a second
/// close is the documented invalid handle.
pub(super) fn safer_close_level_typed(
    state: &ServicesState,
    teb: u64,
    level: u64,
) -> Result<u64, ExitReason> {
    let mut live = state.safer_levels.lock().expect("SAFER level state");
    if live.live.remove(&level).is_none() {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    Ok(1)
}

#[cfg(test)]
#[test]
fn crypto_randomness_is_real_and_the_provider_lifecycle_validates() {
    use crate::cpu::{CpuState, Register};
    use crate::import_table::ImportName;
    use crate::imports::Win64Args;
    use crate::memory::{GuestMemory, MemoryPermissions};
    use crate::services::MockClock;

    let mut registry = ImportRegistry::new();
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    super::super::register_standard_services(&mut registry, state.clone());
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 8192, MemoryPermissions::READ_WRITE)
        .unwrap();
    let call = |memory: &mut GuestMemory, symbol: &str, args: &[u64]| {
        let mut cpu = CpuState::default();
        for (reg, &value) in [Register::Rcx, Register::Rdx, Register::R8, Register::R9]
            .into_iter()
            .zip(args)
        {
            cpu.set(reg, value);
        }
        cpu.set(Register::Rsp, 0x2000);
        for (index, &value) in args.iter().enumerate().skip(4) {
            memory
                .write_u64(0x2000 + 0x28 + (index as u64 - 4) * 8, value)
                .unwrap();
        }
        let descriptor = registry
            .resolve(MODULE, &ImportName::Name(symbol.to_owned()))
            .unwrap();
        (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
    };
    // Acquire, generate, release: the lifecycle validates.
    assert_eq!(
        call(
            &mut memory,
            "CryptAcquireContextA",
            &[0x1100, 0, 0, 1, 0xF0000000]
        ),
        1
    );
    let token = memory.read_u64(0x1100).unwrap();
    assert_ne!(token, 0);
    assert_eq!(call(&mut memory, "CryptGenRandom", &[token, 32, 0x1200]), 1);
    // Two generations differ: the bytes are real entropy, not a fixed fill.
    let mut first = [0; 32];
    memory.read_bytes(0x1200, &mut first).unwrap();
    assert_eq!(call(&mut memory, "CryptGenRandom", &[token, 32, 0x1200]), 1);
    let mut second = [0; 32];
    memory.read_bytes(0x1200, &mut second).unwrap();
    assert_ne!(first, second, "real entropy never repeats a 32-byte draw");
    // RtlGenRandom needs no provider.
    assert_eq!(call(&mut memory, "SystemFunction036", &[0x1200, 16]), 1);
    // Release destroys the token; reuse is a bad handle.
    assert_eq!(call(&mut memory, "CryptReleaseContext", &[token, 0]), 1);
    assert_eq!(call(&mut memory, "CryptGenRandom", &[token, 32, 0x1200]), 0);
    // The fixed user name with its size contract.
    memory.write_u32(0x1300, 32).unwrap();
    assert_eq!(call(&mut memory, "GetUserNameA", &[0x1400, 0x1300]), 1);
    assert_eq!(memory.read_u32(0x1300).unwrap(), 7);
    let mut name = [0; 7];
    memory.read_bytes(0x1400, &mut name).unwrap();
    assert_eq!(&name, b"xenora\0");
    // A small buffer reports the needed size and fails honestly.
    memory.write_u32(0x1300, 3).unwrap();
    assert_eq!(call(&mut memory, "GetUserNameA", &[0x1400, 0x1300]), 0);
    assert_eq!(memory.read_u32(0x1300).unwrap(), 7);
}

#[cfg(test)]
#[test]
fn opened_token_answers_information_classes_and_preserves_output_canary() {
    use crate::cpu::{CpuState, Register};
    use crate::import_table::ImportName;
    use crate::imports::Win64Args;
    use crate::memory::{GuestMemory, MemoryPermissions};
    use crate::services::MockClock;

    let mut registry = ImportRegistry::new();
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    super::super::register_standard_services(&mut registry, state.clone());
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 8192, MemoryPermissions::READ_WRITE)
        .unwrap();
    let try_call = |memory: &mut GuestMemory, symbol: &str, args: &[u64]| {
        let mut cpu = CpuState::default();
        for (reg, &value) in [Register::Rcx, Register::Rdx, Register::R8, Register::R9]
            .into_iter()
            .zip(args)
        {
            cpu.set(reg, value);
        }
        cpu.set(Register::Rsp, 0x2000);
        for (index, &value) in args.iter().enumerate().skip(4) {
            memory
                .write_u64(0x2000 + 0x28 + (index as u64 - 4) * 8, value)
                .unwrap();
        }
        let descriptor = registry
            .resolve(
                if symbol == "CloseHandle" {
                    "kernel32.dll"
                } else {
                    MODULE
                },
                &ImportName::Name(symbol.to_owned()),
            )
            .unwrap();
        (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory)
    };
    let call = |memory: &mut GuestMemory, symbol: &str, args: &[u64]| {
        try_call(memory, symbol, args).unwrap()
    };
    // Open a primary token with TOKEN_QUERY and TOKEN_DUPLICATE.
    assert_eq!(
        call(&mut memory, "OpenProcessToken", &[u64::MAX, 10, 0x1100]),
        1
    );
    let primary = memory.read_u64(0x1100).unwrap();
    assert_ne!(primary, 0);
    assert_eq!(
        call(&mut memory, "OpenProcessToken", &[0xDEAD, 0, 0x1100]),
        0
    );
    // Duplication produces a separately closable impersonation token.
    assert_eq!(
        call(&mut memory, "DuplicateToken", &[primary, 2, 0x1100]),
        1
    );
    let token = memory.read_u64(0x1100).unwrap();
    assert_ne!(token, primary);
    assert_ne!(token, 0);
    // TokenUser answers the synthetic SID with its size contract.
    assert_eq!(
        call(
            &mut memory,
            "GetTokenInformation",
            &[token, 1, 0x1200, 64, 0x1180]
        ),
        1
    );
    assert_eq!(memory.read_u32(0x1180).unwrap(), 28);
    assert_eq!(memory.read_u64(0x1200).unwrap(), 0x1210);
    assert_eq!(
        memory.read_u64(0x1208).unwrap(),
        0,
        "attributes and padding"
    );
    assert_eq!(memory.read_u8(0x1210).unwrap(), 1, "SID revision");
    // A small buffer reports the needed size.
    assert_eq!(
        call(
            &mut memory,
            "GetTokenInformation",
            &[token, 1, 0x1200, 4, 0x1180]
        ),
        0
    );
    assert_eq!(memory.read_u32(0x1180).unwrap(), 28);
    // The full record does not fit at the end of this writable mapping.
    // The first 16 bytes and ReturnLength must retain their original values.
    let canary = [0x5a; 16];
    memory.write_bytes(0x2ff0, &canary).unwrap();
    memory.write_u32(0x1180, 0xabcd).unwrap();
    assert!(matches!(
        try_call(
            &mut memory,
            "GetTokenInformation",
            &[token, 1, 0x2ff0, 28, 0x1180]
        ),
        Err(ExitReason::MemoryFault(_))
    ));
    let mut header = [0; 16];
    memory.read_bytes(0x2ff0, &mut header).unwrap();
    assert_eq!(header, canary);
    assert_eq!(memory.read_u32(0x1180).unwrap(), 0xabcd);
    // EqualSid compares byte-for-byte.
    let sid: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 0xE8, 0x03, 0, 0];
    memory.write_bytes(0x1300, &sid).unwrap();
    memory.write_bytes(0x1310, &sid).unwrap();
    assert_eq!(call(&mut memory, "EqualSid", &[0x1300, 0x1310]), 1);
    memory.write_u8(0x1318, 0xE9).unwrap();
    assert_eq!(call(&mut memory, "EqualSid", &[0x1300, 0x1310]), 0);
    assert_eq!(call(&mut memory, "CloseHandle", &[token]), 1);
    assert_eq!(call(&mut memory, "CloseHandle", &[primary]), 1);
}

#[cfg(test)]
#[test]
fn the_safer_levels_validate_and_compute_a_live_token() {
    use crate::cpu::{CpuState, Register};
    use crate::import_table::ImportName;
    use crate::imports::Win64Args;
    use crate::memory::{GuestMemory, MemoryPermissions};
    use crate::services::MockClock;

    let mut registry = ImportRegistry::new();
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    super::super::register_standard_services(&mut registry, state.clone());
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 8192, MemoryPermissions::READ_WRITE)
        .unwrap();
    let call = |memory: &mut GuestMemory, symbol: &str, args: &[u64]| {
        let mut cpu = CpuState::default();
        for (reg, &value) in [Register::Rcx, Register::Rdx, Register::R8, Register::R9]
            .into_iter()
            .zip(args)
        {
            cpu.set(reg, value);
        }
        cpu.set(Register::Rsp, 0x2000);
        for (index, &value) in args.iter().enumerate().skip(4) {
            memory
                .write_u64(0x2000 + 0x28 + (index as u64 - 4) * 8, value)
                .unwrap();
        }
        let descriptor = registry
            .resolve(
                if symbol == "CloseHandle" {
                    "kernel32.dll"
                } else {
                    MODULE
                },
                &ImportName::Name(symbol.to_owned()),
            )
            .unwrap();
        (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
    };
    // A level validates its scope, level, flags and output pointer.
    assert_eq!(
        call(&mut memory, "SaferCreateLevel", &[2, 0x40000, 1, 0x1100, 0]),
        1
    );
    let level = memory.read_u64(0x1100).unwrap();
    assert_ne!(level, 0);
    assert_eq!(
        call(&mut memory, "SaferCreateLevel", &[9, 0x40000, 1, 0x1100, 0]),
        0,
        "an unknown scope is refused"
    );
    assert_eq!(
        call(&mut memory, "SaferCreateLevel", &[2, 0x33333, 1, 0x1100, 0]),
        0,
        "an unknown level is refused"
    );
    // The synthetic SAFER level returns a live token handle and validates
    // a non-null input token.
    assert_eq!(
        call(
            &mut memory,
            "SaferComputeTokenFromLevel",
            &[level, 0, 0x1100]
        ),
        1
    );
    let primary = memory.read_u64(0x1100).unwrap();
    assert_ne!(primary, 0);
    assert_eq!(
        call(
            &mut memory,
            "GetTokenInformation",
            &[primary, 1, 0x1200, 64, 0x1180]
        ),
        1
    );
    assert_eq!(memory.read_u32(0x1180).unwrap(), 28);
    assert_eq!(
        call(&mut memory, "DuplicateToken", &[primary, 2, 0x1100]),
        1
    );
    let token = memory.read_u64(0x1100).unwrap();
    assert_ne!(token, primary);
    assert_eq!(
        call(
            &mut memory,
            "SaferComputeTokenFromLevel",
            &[level, 0xDEAD, 0x1100]
        ),
        0,
        "a foreign input token fails"
    );
    assert_eq!(
        call(
            &mut memory,
            "SaferComputeTokenFromLevel",
            &[0xDEAD, 0, 0x1100]
        ),
        0,
        "a foreign level handle fails"
    );
    // Closing ends the level once; the second close is invalid.
    assert_eq!(call(&mut memory, "SaferCloseLevel", &[level]), 1);
    assert_eq!(call(&mut memory, "SaferCloseLevel", &[level]), 0);
    // CheckTokenMembership: the machine user's own SID is a member of the
    // machine token, another SID is not, and a foreign token fails.
    memory.write_bytes(0x1300, &MACHINE_SID).unwrap();
    assert_eq!(
        call(&mut memory, "CheckTokenMembership", &[0, 0x1300, 0x1180]),
        1
    );
    assert_eq!(memory.read_u32(0x1180).unwrap(), 1, "own SID is a member");
    let mut other = MACHINE_SID;
    other[8] = 0xE9;
    memory.write_bytes(0x1300, &other).unwrap();
    assert_eq!(
        call(
            &mut memory,
            "CheckTokenMembership",
            &[token, 0x1300, 0x1180]
        ),
        1
    );
    assert_eq!(memory.read_u32(0x1180).unwrap(), 0, "another SID is not");
    assert_eq!(
        call(
            &mut memory,
            "CheckTokenMembership",
            &[0xDEAD, 0x1300, 0x1180]
        ),
        0
    );
    // TokenUser is a query-only information class.
    assert_eq!(
        call(&mut memory, "SetTokenInformation", &[primary, 1, 0x1200, 4]),
        0
    );
    assert_eq!(
        call(&mut memory, "SetTokenInformation", &[0xDEAD, 1, 0x1200, 4]),
        0
    );
    assert_eq!(call(&mut memory, "CloseHandle", &[token]), 1);
    assert_eq!(call(&mut memory, "CloseHandle", &[primary]), 1);
    assert_eq!(call(&mut memory, "CloseHandle", &[primary]), 0);
}

#[cfg(test)]
#[test]
fn security_info_round_trips_waitable_metadata() {
    use super::ServicesState;
    use crate::cpu::{CpuState, Register};
    use crate::import_table::ImportName;
    use crate::imports::Win64Args;
    use crate::memory::{GuestMemory, MemoryPermissions};
    use crate::services::MockClock;
    use std::sync::Arc;

    let mut registry = ImportRegistry::new();
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    super::super::register_standard_services(&mut registry, state.clone());
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 8192, MemoryPermissions::READ_WRITE)
        .unwrap();
    let call = |memory: &mut GuestMemory, module: &str, symbol: &str, args: &[u64]| {
        let mut cpu = CpuState::default();
        for (reg, &value) in [Register::Rcx, Register::Rdx, Register::R8, Register::R9]
            .into_iter()
            .zip(args)
        {
            cpu.set(reg, value);
        }
        cpu.set(Register::Rsp, 0x2000);
        for (index, &value) in args.iter().enumerate().skip(4) {
            memory
                .write_u64(0x2000 + 0x28 + (index as u64 - 4) * 8, value)
                .unwrap();
        }
        let descriptor = registry
            .resolve(module, &ImportName::Name(symbol.to_owned()))
            .unwrap();
        (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
    };

    let event = call(&mut memory, "kernel32.dll", "CreateEventW", &[0, 0, 0, 0]);
    assert_ne!(event, 0);
    let owner_in = [1, 1, 0, 0, 0, 0, 0, 5, 42, 0, 0, 0];
    memory.write_bytes(0x1200, &owner_in).unwrap();
    let acl_in = [2, 0, 8, 0, 0, 0, 0, 0];
    memory.write_bytes(0x1300, &acl_in).unwrap();
    assert_eq!(
        call(
            &mut memory,
            MODULE,
            "SetSecurityInfo",
            &[event, 6, 5, 0x1200, 0, 0x1300, 0]
        ),
        0
    );
    assert_eq!(
        call(
            &mut memory,
            MODULE,
            "GetSecurityInfo",
            &[event, 6, 5, 0x1100, 0, 0x1108, 0, 0x1110]
        ),
        0
    );
    let owner = memory.read_u64(0x1100).unwrap();
    let acl = memory.read_u64(0x1108).unwrap();
    let descriptor = memory.read_u64(0x1110).unwrap();
    assert_eq!(
        owner,
        descriptor + u64::from(memory.read_u32(descriptor + 4).unwrap())
    );
    assert_eq!(
        acl,
        descriptor + u64::from(memory.read_u32(descriptor + 16).unwrap())
    );
    let mut sid = [0; 12];
    memory.read_bytes(owner, &mut sid).unwrap();
    assert_eq!(sid, owner_in);
    let mut acl_bytes = [0; 8];
    memory.read_bytes(acl, &mut acl_bytes).unwrap();
    assert_eq!(acl_bytes, acl_in);
    assert_eq!(
        call(&mut memory, "kernel32.dll", "LocalFree", &[descriptor]),
        0
    );
    assert_eq!(
        call(
            &mut memory,
            MODULE,
            "GetSecurityInfo",
            &[event, 6, 0x10, 0x1100, 0, 0, 0, 0x1110]
        ),
        50
    );
    assert_eq!(
        call(&mut memory, "kernel32.dll", "CloseHandle", &[event]),
        1
    );
    assert_eq!(
        call(
            &mut memory,
            MODULE,
            "GetSecurityInfo",
            &[event, 6, 1, 0x1100, 0, 0, 0, 0x1110]
        ),
        6
    );
}

#[cfg(test)]
#[test]
fn access_check_uses_a_descriptor_and_mapped_access_mask() {
    use crate::cpu::{CpuState, Register};
    use crate::import_table::ImportName;
    use crate::imports::Win64Args;
    use crate::memory::{GuestMemory, MemoryPermissions};
    use crate::services::MockClock;

    let mut registry = ImportRegistry::new();
    let state = Arc::new(ServicesState::new(Arc::new(MockClock::new(0))));
    crate::runtime_table::register(&mut registry, &state);
    let mut memory = GuestMemory::new();
    memory
        .map_region(0x1000, 8192, MemoryPermissions::READ_WRITE)
        .unwrap();
    let invoke = |memory: &mut GuestMemory, symbol: &str, args: &[u64]| {
        let mut cpu = CpuState::default();
        for (reg, &value) in [Register::Rcx, Register::Rdx, Register::R8, Register::R9]
            .into_iter()
            .zip(args)
        {
            cpu.set(reg, value);
        }
        cpu.set(Register::Rsp, 0x2000);
        for (index, &value) in args.iter().enumerate().skip(4) {
            memory
                .write_u64(0x2000 + 0x28 + (index as u64 - 4) * 8, value)
                .unwrap();
        }
        let descriptor = registry
            .resolve(
                if symbol == "CloseHandle" {
                    "kernel32.dll"
                } else {
                    MODULE
                },
                &ImportName::Name(symbol.to_owned()),
            )
            .unwrap();
        (descriptor.handler)(&Win64Args::new(&cpu), &mut cpu, memory).unwrap()
    };
    let call = |memory: &mut GuestMemory, args: &[u64]| invoke(memory, "AccessCheck", args);
    assert_eq!(
        invoke(&mut memory, "OpenProcessToken", &[u64::MAX, 10, 0x1600]),
        1
    );
    let primary = memory.read_u64(0x1600).unwrap();
    assert_eq!(
        invoke(&mut memory, "DuplicateToken", &[primary, 2, 0x1600]),
        1
    );
    let token = memory.read_u64(0x1600).unwrap();
    assert_ne!(token, primary);
    // Owner SY, group BU, DACL granting Everyone the file-read bits and bit 4.
    // The MS-DTYP offsets and ACE size are explicit wire values.
    let descriptor = [
        1, 0, 4, 128, 20, 0, 0, 0, 32, 0, 0, 0, 0, 0, 0, 0, 48, 0, 0, 0, 1, 1, 0, 0, 0, 0, 0, 5,
        18, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 2, 0, 0, 2, 0, 28, 0, 1, 0, 0, 0,
        0, 0, 20, 0, 0x8d, 0, 0x12, 0, 1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0,
    ];
    memory.write_bytes(0x1100, &descriptor).unwrap();
    memory.write_u32(0x1200, 0x0012_0089).unwrap(); // generic read
    memory.write_u32(0x1204, 0x0012_0116).unwrap(); // generic write
    memory.write_u32(0x1208, 0x0012_00A0).unwrap(); // generic execute
    memory.write_u32(0x120C, 0x001F_01FF).unwrap(); // generic all
    memory.write_u32(0x1300, 64).unwrap(); // privilege buffer length
    // The caller maps generic rights before AccessCheck.
    memory.write_u32(0x1608, 0x8000_0000).unwrap();
    let _ = invoke(&mut memory, "MapGenericMask", &[0x1608, 0x1200]);
    let desired = u64::from(memory.read_u32(0x1608).unwrap());
    assert_eq!(desired, 0x0012_0089);
    let args = [
        0x1100, token, desired, 0x1200, 0x1400, 0x1300, 0x1500, 0x1504,
    ];
    assert_eq!(call(&mut memory, &args), 1);
    assert_eq!(memory.read_u32(0x1500).unwrap(), 0x0012_0089, "mapped read");
    assert_eq!(memory.read_u32(0x1504).unwrap(), 1, "access granted");
    // The empty privilege set header is written and the length updated.
    assert_eq!(memory.read_u32(0x1400).unwrap(), 0, "no privileges");
    assert_eq!(
        memory.read_u32(0x1300).unwrap(),
        8,
        "length of the empty set"
    );
    // Specific bits pass through unmapped, combined with generic mapping.
    memory.write_u32(0x1608, 0x8000_0004).unwrap();
    let _ = invoke(&mut memory, "MapGenericMask", &[0x1608, 0x1200]);
    let desired = u64::from(memory.read_u32(0x1608).unwrap());
    assert_eq!(desired, 0x0012_008d);
    memory.write_u32(0x1300, 64).unwrap();
    let args = [
        0x1100, token, desired, 0x1200, 0x1400, 0x1300, 0x1500, 0x1504,
    ];
    assert_eq!(call(&mut memory, &args), 1);
    assert_eq!(
        memory.read_u32(0x1500).unwrap(),
        0x0012_0089 | 4,
        "specific bits survive beside the mapping"
    );
    // A privilege buffer too small reports the needed eight bytes.
    memory.write_u32(0x1300, 4).unwrap();
    assert_eq!(call(&mut memory, &args), 0);
    assert_eq!(
        memory.read_u32(0x1300).unwrap(),
        8,
        "required size reported"
    );
    // A foreign token is a bad handle; a null descriptor is invalid.
    memory.write_u32(0x1300, 64).unwrap();
    let bad_token = [
        0x1100, 0xDEAD, desired, 0x1200, 0x1400, 0x1300, 0x1500, 0x1504,
    ];
    assert_eq!(call(&mut memory, &bad_token), 0);
    let null_sd = [0, token, desired, 0x1200, 0x1400, 0x1300, 0x1500, 0x1504];
    assert_eq!(call(&mut memory, &null_sd), 0);
    assert_eq!(invoke(&mut memory, "CloseHandle", &[token]), 1);
    assert_eq!(invoke(&mut memory, "CloseHandle", &[primary]), 1);
}

pub(super) fn check_token_membership_typed(
    state: &ServicesState,
    memory: &mut crate::memory::GuestMemory,
    teb: u64,
    token: u64,
    sid: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    if token != 0 && token != MACHINE_TOKEN {
        return super::win32_compat_batch208::membership(state, memory, teb, token, sid, output);
    }
    if sid == 0 || output == 0 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    let mut bytes = vec![0u8; MACHINE_SID.len()];
    memory
        .read_bytes(sid, &mut bytes)
        .map_err(ExitReason::MemoryFault)?;
    let member = u32::from(bytes[..] == MACHINE_SID[..]);
    memory
        .write_u32(output, member)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(super) fn set_token_information_typed(
    state: &ServicesState,
    teb: u64,
    token: u64,
) -> Result<u64, ExitReason> {
    if token != MACHINE_TOKEN {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    state.fail(teb, ERROR_NOT_SUPPORTED, 0)
}

pub(super) fn equal_sid_typed(
    memory: &mut crate::memory::GuestMemory,
    left: u64,
    right: u64,
) -> Result<u64, ExitReason> {
    let read_sid = |address: u64| -> Option<Vec<u8>> {
        let revision = memory.read_u8(address).ok()?;
        let count = memory.read_u8(address + 1).ok()? as u64;
        if revision != 1 || count > 15 {
            return None;
        }
        let length = 8 + count * 4;
        let mut bytes = vec![0; length as usize];
        memory.read_bytes(address, &mut bytes).ok()?;
        Some(bytes)
    };
    let (Some(left), Some(right)) = (read_sid(left), read_sid(right)) else {
        return Ok(0);
    };
    Ok(u64::from(left == right))
}

// Keep the documented ABI arguments explicit in the typed service bridge.
#[allow(clippy::too_many_arguments)]
pub(super) fn access_check_typed(
    state: &ServicesState,
    memory: &mut crate::memory::GuestMemory,
    teb: u64,
    descriptor: u64,
    token: u64,
    desired: u64,
    mapping: u64,
    privilege_set: u64,
    privilege_length: u64,
    granted_out: u64,
    status_out: u64,
) -> Result<u64, ExitReason> {
    if descriptor == 0
        || mapping == 0
        || privilege_length == 0
        || granted_out == 0
        || status_out == 0
    {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    if token != MACHINE_TOKEN {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    memory
        .read_u32(descriptor)
        .map_err(ExitReason::MemoryFault)?;
    let length = memory
        .read_u32(privilege_length)
        .map_err(ExitReason::MemoryFault)?;
    if privilege_set != 0 && length < 8 {
        memory
            .write_u32(privilege_length, 8)
            .map_err(ExitReason::MemoryFault)?;
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    }
    if privilege_set != 0 {
        memory
            .write_u32(privilege_set, 0)
            .map_err(ExitReason::MemoryFault)?;
        memory
            .write_u32(privilege_set + 4, 0)
            .map_err(ExitReason::MemoryFault)?;
        memory
            .write_u32(privilege_length, 8)
            .map_err(ExitReason::MemoryFault)?;
    }
    let generic_read = memory.read_u32(mapping).map_err(ExitReason::MemoryFault)?;
    let generic_write = memory
        .read_u32(mapping + 4)
        .map_err(ExitReason::MemoryFault)?;
    let generic_execute = memory
        .read_u32(mapping + 8)
        .map_err(ExitReason::MemoryFault)?;
    let generic_all = memory
        .read_u32(mapping + 12)
        .map_err(ExitReason::MemoryFault)?;
    let mut granted = desired as u32 & !0xF000_0000;
    if desired as u32 & 0x8000_0000 != 0 {
        granted |= generic_read;
    }
    if desired as u32 & 0x4000_0000 != 0 {
        granted |= generic_write;
    }
    if desired as u32 & 0x2000_0000 != 0 {
        granted |= generic_execute;
    }
    if desired as u32 & 0x1000_0000 != 0 {
        granted |= generic_all;
    }
    memory
        .write_u32(granted_out, granted)
        .map_err(ExitReason::MemoryFault)?;
    memory
        .write_u32(status_out, 1)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(super) fn open_process_token_typed(
    state: &ServicesState,
    memory: &mut crate::memory::GuestMemory,
    teb: u64,
    process: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    if process != u64::MAX {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    memory
        .write_u64(output, MACHINE_TOKEN)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

pub(super) fn duplicate_token_typed(
    state: &ServicesState,
    memory: &mut crate::memory::GuestMemory,
    teb: u64,
    token: u64,
    output: u64,
) -> Result<u64, ExitReason> {
    if token != MACHINE_TOKEN {
        return state.fail(teb, ERROR_INVALID_HANDLE, 0);
    }
    memory
        .write_u64(output, MACHINE_TOKEN)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

// Keep the documented ABI arguments explicit in the typed service bridge.
#[allow(clippy::too_many_arguments)]
pub(super) fn get_token_information_typed(
    state: &ServicesState,
    memory: &mut crate::memory::GuestMemory,
    teb: u64,
    token: u64,
    class: u64,
    output: u64,
    length: u64,
    return_length: u64,
) -> Result<u64, ExitReason> {
    if token != MACHINE_TOKEN {
        return super::win32_compat_batch208::information(
            state,
            memory,
            teb,
            token,
            class,
            output,
            length,
            return_length,
        );
    }
    if class != 1 {
        return state.fail(teb, ERROR_INVALID_PARAMETER, 0);
    }
    const HEADER_SIZE: usize = 16;
    const RECORD_SIZE: usize = HEADER_SIZE + MACHINE_SID.len();
    let short = (length as u32) < RECORD_SIZE as u32;
    if !short {
        memory
            .check_write(output, RECORD_SIZE)
            .map_err(ExitReason::MemoryFault)?;
    }
    memory
        .write_u32(return_length, RECORD_SIZE as u32)
        .map_err(ExitReason::MemoryFault)?;
    if short {
        return state.fail(teb, ERROR_INSUFFICIENT_BUFFER, 0);
    }
    let mut record = [0; RECORD_SIZE];
    record[..8].copy_from_slice(&(output + HEADER_SIZE as u64).to_le_bytes());
    record[HEADER_SIZE..].copy_from_slice(&MACHINE_SID);
    memory
        .write_bytes(output, &record)
        .map_err(ExitReason::MemoryFault)?;
    Ok(1)
}

fn phoenix_account_text(
    memory: &crate::memory::GuestMemory,
    p: u64,
) -> Result<Option<String>, ExitReason> {
    if p == 0 {
        return Ok(None);
    }
    let mut units = Vec::new();
    for i in 0..1024u64 {
        let address = p.checked_add(2 * i).ok_or(ExitReason::MemoryFault(
            crate::memory::MemoryError::Overflow,
        ))?;
        let unit = memory.read_u16(address).map_err(ExitReason::MemoryFault)?;
        if unit == 0 {
            return Ok(String::from_utf16(&units).ok());
        }
        units.push(unit);
    }
    Ok(None)
}

pub(super) fn register_phoenix_account_lookup(
    registry: &mut crate::imports::ImportRegistry,
    state: &std::sync::Arc<ServicesState>,
) {
    use crate::imports::ServiceStatus;
    let state = std::sync::Arc::clone(state);
    registry.register_with_status(
        "api-ms-win-security-lsalookup-l2-1-0.dll",
        "LookupAccountNameW",
        ServiceStatus::Partial,
        move |a, c, m| {
            let teb = c.gs_base;
            if a.rdx == 0 || a.r9 == 0 {
                return state.fail(teb, 87, 0);
            }
            let domain = a.get(4, m).map_err(ExitReason::MemoryFault)?;
            let domain_len = a.get(5, m).map_err(ExitReason::MemoryFault)?;
            let use_out = a.get(6, m).map_err(ExitReason::MemoryFault)?;
            if domain_len == 0 || use_out == 0 {
                return state.fail(teb, 87, 0);
            }
            if a.rcx != 0 {
                let Some(system) = phoenix_account_text(m, a.rcx)? else {
                    return state.fail(teb, 87, 0);
                };
                if !system.is_empty() && system != "." && !system.eq_ignore_ascii_case("XENORA") {
                    return state.fail(teb, 50, 0); // no remote domain lookup
                }
            }
            let Some(account) = phoenix_account_text(m, a.rdx)? else {
                return state.fail(teb, 87, 0);
            };
            if !["xenora", "xenora\\xenora", ".\\xenora"]
                .iter()
                .any(|n| account.eq_ignore_ascii_case(n))
            {
                return state.fail(teb, 1332, 0);
            }
            let cb = m.read_u32(a.r9).map_err(ExitReason::MemoryFault)?;
            let cch = m.read_u32(domain_len).map_err(ExitReason::MemoryFault)?;
            if (a.r8 == 0 && cb != 0) || (domain == 0 && cch != 0) {
                return state.fail(teb, 87, 0);
            }
            m.validate_access(a.r9, 4, "write")
                .map_err(ExitReason::MemoryFault)?;
            m.validate_access(domain_len, 4, "write")
                .map_err(ExitReason::MemoryFault)?;
            let sid_len = MACHINE_SID.len() as u32;
            let name = "XENORA"
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<u8>>();
            let need = (name.len() / 2) as u32;
            if cb < sid_len || cch < need {
                m.write_u32(a.r9, sid_len)
                    .map_err(ExitReason::MemoryFault)?;
                m.write_u32(domain_len, need)
                    .map_err(ExitReason::MemoryFault)?;
                return state.fail(teb, 122, 0);
            }
            m.validate_access(a.r8, sid_len as usize, "write")
                .map_err(ExitReason::MemoryFault)?;
            m.validate_access(domain, name.len(), "write")
                .map_err(ExitReason::MemoryFault)?;
            m.validate_access(use_out, 4, "write")
                .map_err(ExitReason::MemoryFault)?;
            m.write_bytes(a.r8, &MACHINE_SID)
                .map_err(ExitReason::MemoryFault)?;
            m.write_bytes(domain, &name)
                .map_err(ExitReason::MemoryFault)?;
            m.write_u32(a.r9, sid_len)
                .map_err(ExitReason::MemoryFault)?;
            m.write_u32(domain_len, need - 1)
                .map_err(ExitReason::MemoryFault)?;
            m.write_u32(use_out, 1).map_err(ExitReason::MemoryFault)?; // SidTypeUser
            Ok(1)
        },
    );
}
