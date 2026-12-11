// SPDX-License-Identifier: GPL-3.0-or-later

//! PBKDF2 as defined by RFC 8018 section 5.2, over the HMAC implementations
//! already packaged for CNG hashing, bound to `BCryptDeriveKeyPBKDF2`.

use super::secret::{SecretBytes, wipe};
use super::{
    CngAlgorithm, MAX_SECRET_BYTES, STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER,
    STATUS_NO_MEMORY, STATUS_NOT_SUPPORTED, STATUS_PROCESS_IS_TERMINATING, STATUS_SUCCESS, exiting,
    provider, status,
};
use crate::cpu::ExitReason;
use crate::memory::GuestMemory;
use crate::services::ServicesState;
use digest::{KeyInit, OutputSizeUser};
use hmac::{Hmac, Mac};

/// Xenora's bound on iterations multiplied by output blocks, which limits the
/// host time one guest call can consume. It admits the largest RFC 6070 case.
const MAX_BLOCK_ITERATIONS: u64 = 1 << 24;
/// Xenora's bound on one derived key.
const MAX_DERIVED_BYTES: usize = 65_536;

fn derive<M>(password: &[u8], salt: &[u8], iterations: u64, output: &mut [u8]) -> Option<()>
where
    M: Mac + KeyInit + Clone,
{
    let keyed = <M as Mac>::new_from_slice(password).ok()?;
    let block_bytes = <M as OutputSizeUser>::output_size();
    for (index, chunk) in output.chunks_mut(block_bytes).enumerate() {
        // Block numbers start at one and are appended big-endian to the salt.
        let number = u32::try_from(index + 1).ok()?;
        let mut mac = keyed.clone();
        mac.update(salt);
        mac.update(&number.to_be_bytes());
        let mut link = mac.finalize().into_bytes();
        let mut sum = link.clone();
        for _ in 1..iterations {
            let mut mac = keyed.clone();
            mac.update(&link);
            link = mac.finalize().into_bytes();
            for (byte, other) in sum.iter_mut().zip(link.iter()) {
                *byte ^= other;
            }
        }
        chunk.copy_from_slice(&sum[..chunk.len()]);
        wipe(&mut link);
        wipe(&mut sum);
    }
    Some(())
}

/// Copy an optional guest input: null is allowed only for an empty one, and a
/// non-null pointer must be a readable guest address.
fn read_input(memory: &GuestMemory, address: u64, length: u32) -> Result<SecretBytes, u32> {
    let length = length as usize;
    if length > MAX_SECRET_BYTES
        || (address == 0 && length != 0)
        || (address != 0 && !memory.can_read(address, length))
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut bytes = SecretBytes::zeroed(length).ok_or(STATUS_NO_MEMORY)?;
    if length != 0 {
        memory
            .read_bytes(address, &mut bytes)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
    }
    Ok(bytes)
}

/// BCryptDeriveKeyPBKDF2 derives a key with an algorithm provider opened with
/// `BCRYPT_ALG_HANDLE_HMAC_FLAG` for SHA-1, SHA-256, SHA-384 or SHA-512.
#[allow(clippy::too_many_arguments)] // Preserves the documented BCrypt ABI.
pub(crate) fn bcrypt_derive_key_pbkdf2_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    prf_handle: u64,
    password: u64,
    password_length: u32,
    salt: u64,
    salt_length: u32,
    iterations: u64,
    derived: u64,
    derived_length: u32,
    flags: u32,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let result = (|| {
        // The provider table is released before the iterations run.
        let algorithm = {
            let cng = state.cng.lock().expect("CNG state");
            let opened = provider(&cng, prf_handle)?;
            if !opened.hmac {
                return Err(STATUS_INVALID_HANDLE);
            }
            opened.algorithm
        };
        let derive_with = match algorithm {
            CngAlgorithm::Sha1 => derive::<Hmac<sha1::Sha1>>,
            CngAlgorithm::Sha256 => derive::<Hmac<sha2::Sha256>>,
            CngAlgorithm::Sha384 => derive::<Hmac<sha2::Sha384>>,
            CngAlgorithm::Sha512 => derive::<Hmac<sha2::Sha512>>,
            CngAlgorithm::Md5
            | CngAlgorithm::Rng
            | CngAlgorithm::Aes
            | CngAlgorithm::Asymmetric(_)
            | CngAlgorithm::EcdsaP256 => {
                return Err(STATUS_NOT_SUPPORTED);
            }
        };
        let derived_length = derived_length as usize;
        if flags != 0
            || iterations == 0
            || derived == 0
            || derived_length == 0
            || derived_length > MAX_DERIVED_BYTES
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let blocks = derived_length.div_ceil(algorithm.digest_length() as usize) as u64;
        if iterations
            .checked_mul(blocks)
            .is_none_or(|work| work > MAX_BLOCK_ITERATIONS)
            || !memory.can_write(derived, derived_length)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let password = read_input(memory, password, password_length)?;
        let salt = read_input(memory, salt, salt_length)?;
        let mut key = SecretBytes::zeroed(derived_length).ok_or(STATUS_NO_MEMORY)?;
        derive_with(&password, &salt, iterations, &mut key).ok_or(STATUS_INVALID_PARAMETER)?;
        memory
            .write_bytes(derived, &key)
            .map_err(|_| STATUS_INVALID_PARAMETER)
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}
