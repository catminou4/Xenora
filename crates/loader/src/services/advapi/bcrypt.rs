// SPDX-License-Identifier: GPL-3.0-or-later

//! User-mode CNG random generation, hashing, AES and PBKDF2.
//!
//! Random bytes come from the host entropy source. Hash digests, AES-GCM and
//! the AES block primitive come from the established RustCrypto
//! implementations already packaged as `sha2`, `sha1`, `md-5` and `aes-gcm`.
//! The ECB, CBC and CFB modes and PBKDF2 are built on them here; expectations
//! in tests are independent published known answers.

pub(crate) mod asymmetric;
mod modes;
mod pbkdf2;
mod secret;

pub(crate) use pbkdf2::bcrypt_derive_key_pbkdf2_typed;

use super::{ServicesState, fill_random};
mod asym209;
pub(crate) use asym209::register as register_asym209;
use crate::cpu::ExitReason;
use crate::memory::{DYNAMIC_BUDGET, GuestMemory};
use aes_gcm::aead::generic_array::typenum::{U12, U16};
use aes_gcm::aead::{AeadCore, AeadInPlace, KeyInit};
use aes_gcm::aes::Aes192;
use aes_gcm::{Aes128Gcm, Aes256Gcm, AesGcm, Nonce, Tag};
use modes::{BLOCK, BlockCipher, Direction, Mode};
use secret::SecretBytes;

type Aes192Gcm = AesGcm<Aes192, U12>;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_PROVIDERS: usize = 64;
const MAX_HASHES: usize = 128;
const MAX_KEYS: usize = 128;
const MAX_NAME_UNITS: u64 = 256;
const OBJECT_LENGTH: u32 = 128;
const AES_BLOCK_BYTES: u32 = 16;
const AES_KEY_OBJECT_LENGTH: u32 = 512;
const GCM_NONCE_BYTES: usize = 12;
const GCM_TAG_BYTES: u32 = 16;
const MAX_CIPHER_BYTES: usize = 16 * 1024 * 1024;
const MAX_AAD_BYTES: usize = 1024 * 1024;
const AUTH_INFO_BYTES: usize = 88;
const AUTH_INFO_VERSION: u32 = 1;
const CHAINING_MODE_PROPERTY: &str = "ChainingMode";
const CHAINING_MODE_GCM: &str = "ChainingModeGCM";
const CHAINING_MODE_CBC: &str = "ChainingModeCBC";
const CHAINING_MODE_ECB: &str = "ChainingModeECB";
const CHAINING_MODE_CFB: &str = "ChainingModeCFB";
const MESSAGE_BLOCK_LENGTH_PROPERTY: &str = "MessageBlockLength";
/// The documented default: 8-bit cipher feedback.
const CFB_DEFAULT_SEGMENT: u32 = 1;
const BCRYPT_BLOCK_PADDING: u32 = 0x1;

const BCRYPT_RNG_ALG_HANDLE: u64 = 0x81;
const BCRYPT_RNG_USE_ENTROPY_IN_BUFFER: u32 = 0x1;
const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x2;
const BCRYPT_HASH_REUSABLE_FLAG: u32 = 0x20;
const BCRYPT_ALG_HANDLE_HMAC_FLAG: u32 = 0x8;
const MAX_SECRET_BYTES: usize = 65_536;

const STATUS_SUCCESS: u32 = 0;
const STATUS_UNSUCCESSFUL: u32 = 0xC000_0001;
const STATUS_INVALID_HANDLE: u32 = 0xC000_0008;
const STATUS_INVALID_PARAMETER: u32 = 0xC000_000D;
const STATUS_NO_MEMORY: u32 = 0xC000_0017;
const STATUS_BUFFER_TOO_SMALL: u32 = 0xC000_0023;
const STATUS_DATA_ERROR: u32 = 0xC000_003E;
const STATUS_NOT_SUPPORTED: u32 = 0xC000_00BB;
const STATUS_PROCESS_IS_TERMINATING: u32 = 0xC000_010A;
const STATUS_INVALID_BUFFER_SIZE: u32 = 0xC000_0206;
const STATUS_AUTH_TAG_MISMATCH: u32 = 0xC000_A002;
const STATUS_NOT_FOUND: u32 = 0xC000_0225;

static NEXT_PROVIDER: AtomicU64 = AtomicU64::new(0x4243_5259_0000_0004);
static NEXT_HASH: AtomicU64 = AtomicU64::new(0x4841_5348_0000_0004);
static NEXT_KEY: AtomicU64 = AtomicU64::new(0x4B45_5900_0000_0004);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CngAlgorithm {
    Rng,
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
    Aes,
    Asymmetric(xenora_cng::Algorithm),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChainingMode {
    Cbc,
    Ecb,
    Cfb,
    Gcm,
}

impl ChainingMode {
    fn name(self) -> &'static str {
        match self {
            Self::Cbc => CHAINING_MODE_CBC,
            Self::Ecb => CHAINING_MODE_ECB,
            Self::Cfb => CHAINING_MODE_CFB,
            Self::Gcm => CHAINING_MODE_GCM,
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            CHAINING_MODE_CBC => Some(Self::Cbc),
            CHAINING_MODE_ECB => Some(Self::Ecb),
            CHAINING_MODE_CFB => Some(Self::Cfb),
            CHAINING_MODE_GCM => Some(Self::Gcm),
            _ => None,
        }
    }
    EcdsaP256,
}

impl CngAlgorithm {
    fn name(self) -> &'static str {
        match self {
            Self::Rng => "RNG",
            Self::EcdsaP256 => "ECDSA_P256",
            Self::Md5 => "MD5",
            Self::Sha1 => "SHA1",
            Self::Sha256 => "SHA256",
            Self::Sha384 => "SHA384",
            Self::Sha512 => "SHA512",
            Self::Aes => "AES",
            Self::Asymmetric(algorithm) => algorithm.name(),
        }
    }

    fn marker_id(self) -> u8 {
        // Preserve the existing caller-owned hash marker for the admitted
        // symmetric/hash algorithms, independent of enum representation.
        match self {
            Self::Rng => 0,
            Self::Md5 => 1,
            Self::Sha1 => 2,
            Self::Sha256 => 3,
            Self::Sha384 => 4,
            Self::Sha512 => 5,
            Self::Aes => 6,
            Self::Asymmetric(_) => 7,
        }
    }

    fn digest_length(self) -> u32 {
        match self {
            Self::Md5 => 16,
            Self::Sha1 => 20,
            Self::Sha256 => 32,
            Self::Sha384 => 48,
            Self::Sha512 => 64,
            Self::Rng | Self::Aes | Self::Asymmetric(_) => 0,
            Self::Rng | Self::EcdsaP256 => 0,
        }
    }

    fn block_length(self) -> u32 {
        match self {
            Self::Md5 | Self::Sha1 | Self::Sha256 => 64,
            Self::Sha384 | Self::Sha512 => 128,
            Self::Aes => AES_BLOCK_BYTES,
            Self::Rng | Self::Asymmetric(_) => 0,
            Self::Rng | Self::EcdsaP256 => 0,
        }
    }
}

#[derive(Clone)]
enum DigestState {
    Md5(md5::Md5),
    Sha1(sha1::Sha1),
    Sha256(sha2::Sha256),
    Sha384(sha2::Sha384),
    Sha512(sha2::Sha512),
    HmacMd5(hmac::Hmac<md5::Md5>),
    HmacSha1(hmac::Hmac<sha1::Sha1>),
    HmacSha256(hmac::Hmac<sha2::Sha256>),
    HmacSha384(hmac::Hmac<sha2::Sha384>),
    HmacSha512(hmac::Hmac<sha2::Sha512>),
}

impl DigestState {
    fn new(algorithm: CngAlgorithm, hmac_enabled: bool, key: &[u8]) -> Option<Self> {
        use digest::Digest;
        use hmac::Mac;
        if algorithm.digest_length()==0{return None;}
        if hmac_enabled {
            return Some(match algorithm {
                CngAlgorithm::Md5 => {
                    Self::HmacMd5(<hmac::Hmac<md5::Md5> as Mac>::new_from_slice(key).ok()?)
                }
                CngAlgorithm::Sha1 => {
                    Self::HmacSha1(<hmac::Hmac<sha1::Sha1> as Mac>::new_from_slice(key).ok()?)
                }
                CngAlgorithm::Sha256 => {
                    Self::HmacSha256(<hmac::Hmac<sha2::Sha256> as Mac>::new_from_slice(key).ok()?)
                }
                CngAlgorithm::Sha384 => {
                    Self::HmacSha384(<hmac::Hmac<sha2::Sha384> as Mac>::new_from_slice(key).ok()?)
                }
                CngAlgorithm::Sha512 => {
                    Self::HmacSha512(<hmac::Hmac<sha2::Sha512> as Mac>::new_from_slice(key).ok()?)
                }
                CngAlgorithm::Rng | CngAlgorithm::Aes | CngAlgorithm::Asymmetric(_) => {
                    unreachable!("RNG and AES have no hash digest")
                }
                CngAlgorithm::Rng | CngAlgorithm::EcdsaP256 => unreachable!("non-hash algorithm"),
            });
        }
        Some(match algorithm {
            CngAlgorithm::Md5 => Self::Md5(md5::Md5::new()),
            CngAlgorithm::Sha1 => Self::Sha1(sha1::Sha1::new()),
            CngAlgorithm::Sha256 => Self::Sha256(sha2::Sha256::new()),
            CngAlgorithm::Sha384 => Self::Sha384(sha2::Sha384::new()),
            CngAlgorithm::Sha512 => Self::Sha512(sha2::Sha512::new()),
            CngAlgorithm::Rng | CngAlgorithm::Aes | CngAlgorithm::Asymmetric(_) => {
                unreachable!("RNG and AES have no hash digest")
            }
            CngAlgorithm::Rng | CngAlgorithm::EcdsaP256 => unreachable!("non-hash algorithm"),
        })
    }

    fn update(&mut self, bytes: &[u8]) {
        use digest::Digest;
        use hmac::Mac;
        match self {
            Self::Md5(digest) => digest.update(bytes),
            Self::Sha1(digest) => digest.update(bytes),
            Self::Sha256(digest) => digest.update(bytes),
            Self::Sha384(digest) => digest.update(bytes),
            Self::Sha512(digest) => digest.update(bytes),
            Self::HmacMd5(mac) => Mac::update(mac, bytes),
            Self::HmacSha1(mac) => Mac::update(mac, bytes),
            Self::HmacSha256(mac) => Mac::update(mac, bytes),
            Self::HmacSha384(mac) => Mac::update(mac, bytes),
            Self::HmacSha512(mac) => Mac::update(mac, bytes),
        }
    }

    fn finish(&self) -> Vec<u8> {
        use digest::Digest;
        use hmac::Mac;
        match self {
            Self::Md5(digest) => digest.clone().finalize().to_vec(),
            Self::Sha1(digest) => digest.clone().finalize().to_vec(),
            Self::Sha256(digest) => digest.clone().finalize().to_vec(),
            Self::Sha384(digest) => digest.clone().finalize().to_vec(),
            Self::Sha512(digest) => digest.clone().finalize().to_vec(),
            Self::HmacMd5(mac) => Mac::finalize(mac.clone()).into_bytes().to_vec(),
            Self::HmacSha1(mac) => Mac::finalize(mac.clone()).into_bytes().to_vec(),
            Self::HmacSha256(mac) => Mac::finalize(mac.clone()).into_bytes().to_vec(),
            Self::HmacSha384(mac) => Mac::finalize(mac.clone()).into_bytes().to_vec(),
            Self::HmacSha512(mac) => Mac::finalize(mac.clone()).into_bytes().to_vec(),
        }
    }
}

struct Provider {
    algorithm: CngAlgorithm,
    reusable: bool,
    hmac: bool,
    chaining: ChainingMode,
}

struct HashObject {
    algorithm: CngAlgorithm,
    hmac: bool,
    key: Vec<u8>,
    digest: DigestState,
    reusable: bool,
    finished: bool,
    object_memory: Option<(u64, u32)>,
}

struct SymmetricKey {
    algorithm: CngAlgorithm,
    chaining: ChainingMode,
    /// Cipher feedback segment size in bytes.
    message_block: u32,
    /// Wiped when the key is destroyed or the process state is dropped.
    key: SecretBytes,
    object_memory: Option<(u64, u32)>,
}

#[derive(Default)]
pub(crate) struct CngState {
    providers: BTreeMap<u64, Provider>,
    hashes: BTreeMap<u64, HashObject>,
    keys: BTreeMap<u64, SymmetricKey>,
    pairs: BTreeMap<u64, asymmetric::Pair>,
    secrets: BTreeMap<u64, asymmetric::Agreed>,
    keys209: BTreeMap<u64, asym209::Key209>,
}

fn status(code: u32) -> Result<u64, ExitReason> {
    Ok(u64::from(code))
}

fn provider_name(memory: &GuestMemory, address: u64) -> Result<String, u32> {
    if address == 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut units = Vec::new();
    for index in 0..MAX_NAME_UNITS {
        let unit_address = address
            .checked_add(index * 2)
            .ok_or(STATUS_INVALID_PARAMETER)?;
        let unit = memory
            .read_u16(unit_address)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        if unit == 0 {
            return String::from_utf16(&units).map_err(|_| STATUS_INVALID_PARAMETER);
        }
        units.push(unit);
    }
    Err(STATUS_INVALID_PARAMETER)
}

fn algorithm_name(name: &str) -> Option<CngAlgorithm> {
    match name {
        "RNG" => Some(CngAlgorithm::Rng),
        "ECDSA_P256" => Some(CngAlgorithm::EcdsaP256),
        "MD5" => Some(CngAlgorithm::Md5),
        "SHA1" => Some(CngAlgorithm::Sha1),
        "SHA256" => Some(CngAlgorithm::Sha256),
        "SHA384" => Some(CngAlgorithm::Sha384),
        "SHA512" => Some(CngAlgorithm::Sha512),
        "AES" => Some(CngAlgorithm::Aes),
        name => xenora_cng::Algorithm::from_name(name).map(CngAlgorithm::Asymmetric),
    }
}

fn next_token(counter: &AtomicU64) -> Result<u64, u32> {
    counter
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
            next.checked_add(4)
        })
        .map_err(|_| STATUS_NO_MEMORY)
}

fn provider(state: &CngState, handle: u64) -> Result<&Provider, u32> {
    state.providers.get(&handle).ok_or(STATUS_INVALID_HANDLE)
}

fn wide_property(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn object_property(
    algorithm: CngAlgorithm,
    chaining: Option<ChainingMode>,
    property: &str,
) -> Option<Vec<u8>> {
    let dword = |value: u32| Some(value.to_le_bytes().to_vec());
    match property {
        "HashDigestLength" if algorithm.digest_length() != 0 => dword(algorithm.digest_length()),
        "HashBlockLength" if algorithm.block_length() != 0 => dword(algorithm.block_length()),
        "ObjectLength" if algorithm.digest_length() != 0 => dword(OBJECT_LENGTH),
        "ObjectLength" if algorithm == CngAlgorithm::Aes => dword(AES_KEY_OBJECT_LENGTH),
        "BlockLength" if algorithm == CngAlgorithm::Aes => dword(AES_BLOCK_BYTES),
        "AuthTagLength" if algorithm == CngAlgorithm::Aes => dword(GCM_TAG_BYTES),
        "ChainingMode" => chaining.map(|mode| wide_property(mode.name())),
        "AlgorithmName" => Some(wide_property(algorithm.name())),
        "KeyLengths" => {
            let CngAlgorithm::Asymmetric(algorithm) = algorithm else {
                return None;
            };
            let min = algorithm.default_bits();
            if min == 0 {
                return None;
            }
            let (max, increment) = if algorithm == xenora_cng::Algorithm::Rsa {
                (3072u32, 1024u32)
            } else {
                (min, 0)
            };
            Some(
                [min, max, increment]
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect(),
            )
        }
        _ => None,
    }
}

/// Properties that exist only on a key object.
fn key_property(key: &SymmetricKey, property: &str) -> Option<Vec<u8>> {
    let dword = |value: u32| Some(value.to_le_bytes().to_vec());
    match property {
        "KeyLength" | "KeyStrength" => dword(key.key.len() as u32 * 8),
        MESSAGE_BLOCK_LENGTH_PROPERTY if key.chaining == ChainingMode::Cfb => {
            dword(key.message_block)
        }
        "KeyLength" if algorithm==CngAlgorithm::EcdsaP256 => dword(256),
        "KeyLengths" if algorithm==CngAlgorithm::EcdsaP256 => Some([256u32,256,0].into_iter().flat_map(u32::to_le_bytes).collect()),
        "AlgorithmName" => Some(
            algorithm
                .name()
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect(),
        ),
        _ => None,
    }
}

fn exiting(state: &ServicesState) -> bool {
    state
        .exit_status
        .lock()
        .expect("guest exit status")
        .is_some()
}

/// BCryptOpenAlgorithmProvider opens the documented RNG and hash algorithms.
pub(crate) fn bcrypt_open_algorithm_provider_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    output: u64,
    algorithm_address: u64,
    implementation_address: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let mut cng = state.cng.lock().expect("CNG state");
    let result = (|| {
        if output == 0 || !memory.can_write(output, size_of::<u64>()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let flags = flags as u32;
        if flags & !(BCRYPT_HASH_REUSABLE_FLAG | BCRYPT_ALG_HANDLE_HMAC_FLAG) != 0 {
            return Err(STATUS_NOT_SUPPORTED);
        }
        let algorithm_text = provider_name(memory, algorithm_address)?;
        let implementation = if implementation_address == 0 {
            None
        } else {
            Some(provider_name(memory, implementation_address)?)
        };
        let Some(algorithm) = algorithm_name(&algorithm_text) else {
            return Err(STATUS_NOT_FOUND);
        };
        if !matches!(
            implementation.as_deref(),
            None | Some("Microsoft Primitive Provider")
        ) {
            return Err(STATUS_NOT_FOUND);
        }
        if matches!(algorithm,CngAlgorithm::Rng|CngAlgorithm::EcdsaP256) && flags != 0 {
            return Err(STATUS_NOT_SUPPORTED);
        }
        if matches!(algorithm, CngAlgorithm::Aes | CngAlgorithm::Asymmetric(_)) && flags != 0 {
            return Err(STATUS_NOT_SUPPORTED);
        }
        if cng.providers.len() >= MAX_PROVIDERS {
            return Err(STATUS_NO_MEMORY);
        }
        let handle = next_token(&NEXT_PROVIDER)?;
        memory
            .write_u64(output, handle)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        cng.providers.insert(
            handle,
            Provider {
                algorithm,
                reusable: flags & BCRYPT_HASH_REUSABLE_FLAG != 0,
                hmac: flags & BCRYPT_ALG_HANDLE_HMAC_FLAG != 0,
                chaining: ChainingMode::Cbc,
            },
        );
        Ok(())
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}

/// BCryptGenRandom fills the buffer with real host entropy exactly as documented.
pub(crate) fn bcrypt_gen_random_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    provider_handle: u64,
    buffer: u64,
    length: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let cng = state.cng.lock().expect("CNG state");
    let result = (|| {
        let length = length as u32 as usize;
        let flags = flags as u32;
        let system_preferred = flags & BCRYPT_USE_SYSTEM_PREFERRED_RNG != 0;
        if flags & !(BCRYPT_RNG_USE_ENTROPY_IN_BUFFER | BCRYPT_USE_SYSTEM_PREFERRED_RNG) != 0
            || (system_preferred && provider_handle != 0)
            || length as u64 > DYNAMIC_BUDGET
            || buffer == 0
            || !memory.can_write(buffer, length)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if !system_preferred && provider_handle != BCRYPT_RNG_ALG_HANDLE {
            let opened = provider(&cng, provider_handle)?;
            if opened.algorithm != CngAlgorithm::Rng {
                return Err(STATUS_INVALID_HANDLE);
            }
        }
        if length == 0 {
            return Ok(());
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(length)
            .map_err(|_| STATUS_NO_MEMORY)?;
        bytes.resize(length, 0);
        fill_random(&mut bytes).map_err(|_| STATUS_UNSUCCESSFUL)?;
        memory
            .write_bytes(buffer, &bytes)
            .map_err(|_| STATUS_INVALID_PARAMETER)
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}

#[allow(clippy::too_many_arguments)] // Shared implementation preserves the documented BCrypt ABI.
fn create_hash_locked(
    cng: &mut CngState,
    memory: &mut GuestMemory,
    algorithm_handle: u64,
    object: u64,
    object_length: u32,
    secret: u64,
    secret_length: u32,
    flags: u64,
) -> Result<(u64, HashObject), u32> {
    if flags as u32 & !BCRYPT_HASH_REUSABLE_FLAG != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let (algorithm, provider_reusable, hmac_enabled) = {
        let opened = provider(cng, algorithm_handle)?;
        (opened.algorithm, opened.reusable, opened.hmac)
    };
    if secret == 0 && secret_length != 0
        || secret_length as usize > MAX_SECRET_BYTES
        || !hmac_enabled && (secret != 0 || secret_length != 0)
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut key = vec![0u8; secret_length as usize];
    if secret_length != 0 {
        memory
            .read_bytes(secret, &mut key)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
    }
    let Some(digest) = DigestState::new(algorithm, hmac_enabled, &key) else {
        return Err(STATUS_INVALID_PARAMETER);
    };
    if algorithm.digest_length() == 0 {
        return Err(STATUS_INVALID_HANDLE);
    }
    if (object == 0) != (object_length == 0) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let object_memory = if object == 0 {
        None
    } else {
        if object_length < OBJECT_LENGTH || !memory.can_write(object, object_length as usize) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        Some((object, object_length))
    };
    if cng.hashes.len() >= MAX_HASHES {
        return Err(STATUS_NO_MEMORY);
    }
    let handle = next_token(&NEXT_HASH)?;
    if let Some((object, _)) = object_memory {
        let mut marker = [0u8; OBJECT_LENGTH as usize];
        marker[..8].copy_from_slice(&handle.to_le_bytes());
        marker[8] = algorithm.marker_id();
        memory
            .write_bytes(object, &marker)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
    }
    Ok((
        handle,
        HashObject {
            algorithm,
            hmac: hmac_enabled,
            key,
            digest,
            reusable: provider_reusable || flags as u32 & BCRYPT_HASH_REUSABLE_FLAG != 0,
            finished: false,
            object_memory,
        },
    ))
}

/// BCryptCreateHash creates independent incremental hash state.
#[allow(clippy::too_many_arguments)] // Preserves the documented BCrypt ABI.
pub(crate) fn bcrypt_create_hash_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    algorithm_handle: u64,
    output: u64,
    object: u64,
    object_length: u32,
    secret: u64,
    secret_length: u32,
    flags: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let mut cng = state.cng.lock().expect("CNG state");
    let result = (|| {
        if output == 0 || !memory.can_write(output, 8) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        memory
            .write_u64(output, 0)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        let (handle, object) = create_hash_locked(
            &mut cng,
            memory,
            algorithm_handle,
            object,
            object_length,
            secret,
            secret_length,
            flags,
        )?;
        memory
            .write_u64(output, handle)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        cng.hashes.insert(handle, object);
        Ok(())
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}

/// BCryptHash performs one complete hash or MAC operation and always destroys its temporary object.
#[allow(clippy::too_many_arguments)] // Preserves the documented BCrypt ABI.
pub(crate) fn bcrypt_hash_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    algorithm_handle: u64,
    secret: u64,
    secret_length: u32,
    input: u64,
    input_length: u32,
    output: u64,
    output_length: u32,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let mut cng = state.cng.lock().expect("CNG state");
    let result = (|| {
        if input == 0 && input_length != 0 || output == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let (_handle, mut object) = create_hash_locked(
            &mut cng,
            memory,
            algorithm_handle,
            0,
            0,
            secret,
            secret_length,
            0,
        )?;
        if output_length != object.algorithm.digest_length()
            || !memory.can_write(output, output_length as usize)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        if input_length != 0 {
            let mut bytes = Vec::new();
            bytes
                .try_reserve_exact(input_length as usize)
                .map_err(|_| STATUS_NO_MEMORY)?;
            bytes.resize(input_length as usize, 0);
            memory
                .read_bytes(input, &mut bytes)
                .map_err(|_| STATUS_INVALID_PARAMETER)?;
            object.digest.update(&bytes);
        }
        memory
            .write_bytes(output, &object.digest.finish())
            .map_err(|_| STATUS_INVALID_PARAMETER)
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}

/// BCryptDuplicateHash clones all state of an existing hash object at the point of duplication.
pub(crate) fn bcrypt_duplicate_hash_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    hash_handle: u64,
    output: u64,
    object: u64,
    object_length: u32,
    flags: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let mut cng = state.cng.lock().expect("CNG state");
    let result = (|| {
        if output == 0 || !memory.can_write(output, 8) || flags as u32 != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        memory
            .write_u64(output, 0)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        if (object == 0) != (object_length == 0) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let object_memory = if object == 0 {
            None
        } else {
            if object_length < OBJECT_LENGTH || !memory.can_write(object, object_length as usize) {
                return Err(STATUS_INVALID_PARAMETER);
            }
            Some((object, object_length))
        };
        let Some(source) = cng.hashes.get(&hash_handle) else {
            return Err(STATUS_INVALID_HANDLE);
        };
        if cng.hashes.len() >= MAX_HASHES {
            return Err(STATUS_NO_MEMORY);
        }
        let handle = next_token(&NEXT_HASH)?;
        let duplicate = HashObject {
            algorithm: source.algorithm,
            hmac: source.hmac,
            key: source.key.clone(),
            digest: source.digest.clone(),
            reusable: source.reusable,
            finished: source.finished,
            object_memory,
        };
        if let Some((object, _)) = object_memory {
            let mut marker = [0u8; OBJECT_LENGTH as usize];
            marker[..8].copy_from_slice(&handle.to_le_bytes());
            marker[8] = duplicate.algorithm.marker_id();
            memory
                .write_bytes(object, &marker)
                .map_err(|_| STATUS_INVALID_PARAMETER)?;
        }
        memory
            .write_u64(output, handle)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        cng.hashes.insert(handle, duplicate);
        Ok(())
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}

/// BCryptHashData appends bytes to a live incremental hash.
pub(crate) fn bcrypt_hash_data_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    hash_handle: u64,
    input: u64,
    input_length: u32,
    flags: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let mut cng = state.cng.lock().expect("CNG state");
    let result = (|| {
        if flags as u32 != 0 || (input == 0 && input_length != 0) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let object = cng
            .hashes
            .get_mut(&hash_handle)
            .ok_or(STATUS_INVALID_HANDLE)?;
        if object.finished {
            return Err(STATUS_INVALID_HANDLE);
        }
        if input_length != 0 {
            let mut bytes = vec![0u8; input_length as usize];
            memory
                .read_bytes(input, &mut bytes)
                .map_err(|_| STATUS_INVALID_PARAMETER)?;
            object.digest.update(&bytes);
        }
        Ok(())
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}

/// BCryptFinishHash writes the exact digest length and ends non-reusable state.
pub(crate) fn bcrypt_finish_hash_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    hash_handle: u64,
    output: u64,
    output_length: u32,
    flags: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let mut cng = state.cng.lock().expect("CNG state");
    let result = (|| {
        if flags as u32 != 0 || output == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let object = cng
            .hashes
            .get_mut(&hash_handle)
            .ok_or(STATUS_INVALID_HANDLE)?;
        if object.finished {
            return Err(STATUS_INVALID_HANDLE);
        }
        let length = object.algorithm.digest_length();
        if output_length != length || !memory.can_write(output, length as usize) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let digest = object.digest.finish();
        memory
            .write_bytes(output, &digest)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        if object.reusable {
            object.digest = DigestState::new(object.algorithm, object.hmac, &object.key)
                .ok_or(STATUS_INVALID_PARAMETER)?;
        } else {
            object.finished = true;
        }
        Ok(())
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}

/// BCryptDestroyHash destroys one hash handle and scrubs caller-supplied object memory.
pub(crate) fn bcrypt_destroy_hash_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    hash_handle: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let mut cng = state.cng.lock().expect("CNG state");
    let Some(object) = cng.hashes.remove(&hash_handle) else {
        return status(STATUS_INVALID_HANDLE);
    };
    if let Some((address, length)) = object.object_memory {
        let _ = memory.write_bytes(address, &vec![0; length as usize]);
    }
    status(STATUS_SUCCESS)
}

/// BCryptGetProperty reports documented provider, hash and key properties.
#[allow(clippy::too_many_arguments)] // Preserves the documented BCrypt ABI.
pub(crate) fn bcrypt_get_property_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    object_handle: u64,
    property_address: u64,
    output: u64,
    output_length: u32,
    result_length: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let cng = state.cng.lock().expect("CNG state");
    let result = (|| {
        if flags as u32 != 0 || result_length == 0 || !memory.can_write(result_length, 4) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        memory
            .write_u32(result_length, 0)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        let property = provider_name(memory, property_address)?;
        if let Some(pair) = cng.pairs.get(&object_handle) {
            let value = match property.as_str() {
                "KeyLength" | "KeyStrength" => pair.bits.to_le_bytes().to_vec(),
                "AlgorithmName" => wide_property(pair.algorithm.name()),
                _ => return Err(STATUS_NOT_SUPPORTED),
            };
            return asymmetric::write_result(memory, output, output_length, result_length, &value);
        }
        let (algorithm, chaining) = if let Some(opened) = cng.providers.get(&object_handle) {
            (
                opened.algorithm,
                (!matches!(opened.algorithm, CngAlgorithm::Asymmetric(_)))
                    .then_some(opened.chaining),
            )
        let algorithm = if let Some(opened) = cng.providers.get(&object_handle) {
            opened.algorithm
        } else if cng.keys209.contains_key(&object_handle) {
            CngAlgorithm::EcdsaP256
        } else if let Some(object) = cng.hashes.get(&object_handle) {
            (object.algorithm, None)
        } else if let Some(key) = cng.keys.get(&object_handle) {
            (key.algorithm, Some(key.chaining))
        } else {
            return Err(STATUS_INVALID_HANDLE);
        };
        let value = cng
            .keys
            .get(&object_handle)
            .and_then(|key| key_property(key, &property))
            .or_else(|| object_property(algorithm, chaining, &property));
        let Some(value) = value else {
            return Err(STATUS_NOT_SUPPORTED);
        };
        memory
            .write_u32(result_length, value.len() as u32)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        if output == 0 {
            return Ok(());
        }
        if output_length < value.len() as u32 {
            return Err(STATUS_BUFFER_TOO_SMALL);
        }
        if !memory.can_write(output, value.len()) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        memory
            .write_bytes(output, &value)
            .map_err(|_| STATUS_INVALID_PARAMETER)
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}

/// BCryptCloseAlgorithmProvider ends the provider's life exactly as documented.
pub(crate) fn bcrypt_close_algorithm_provider_typed(
    state: &ServicesState,
    provider_handle: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let mut cng = state.cng.lock().expect("CNG state");
    if flags as u32 != 0 {
        return status(STATUS_INVALID_PARAMETER);
    }
    if cng.providers.remove(&provider_handle).is_none() {
        return status(STATUS_INVALID_HANDLE);
    }
    status(STATUS_SUCCESS)
}

/// BCryptSetProperty applies the two writable properties: the chaining mode of
/// an AES provider or key, and the cipher feedback segment size of a CFB key.
pub(crate) fn bcrypt_set_property_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    object_handle: u64,
    property_address: u64,
    input: u64,
    input_length: u32,
    flags: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let mut cng = state.cng.lock().expect("CNG state");
    let result = (|| {
        if flags as u32 != 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let property = provider_name(memory, property_address)?;
        if let Some(secret) = cng.secrets.get_mut(&object_handle) {
            return asymmetric::set_secret_property(memory, secret, &property, input, input_length);
        }
        if input == 0 || input_length == 0 || !memory.can_read(input, input_length as usize) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        match property.as_str() {
            CHAINING_MODE_PROPERTY => {
                let mode = ChainingMode::from_name(&provider_name(memory, input)?)
                    .ok_or(STATUS_INVALID_PARAMETER)?;
                set_chaining_mode(&mut cng, object_handle, mode)
            }
            MESSAGE_BLOCK_LENGTH_PROPERTY => {
                if input_length != 4 {
                    return Err(STATUS_INVALID_PARAMETER);
                }
                let length = memory
                    .read_u32(input)
                    .map_err(|_| STATUS_INVALID_PARAMETER)?;
                set_message_block_length(&mut cng, object_handle, length)
            }
            _ => Err(STATUS_NOT_SUPPORTED),
        }
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}

fn set_chaining_mode(cng: &mut CngState, handle: u64, mode: ChainingMode) -> Result<(), u32> {
    if let Some(provider) = cng.providers.get_mut(&handle) {
        if provider.algorithm != CngAlgorithm::Aes {
            return Err(STATUS_NOT_SUPPORTED);
        }
        provider.chaining = mode;
        return Ok(());
    }
    let key = cng.keys.get_mut(&handle).ok_or(STATUS_INVALID_HANDLE)?;
    key.chaining = mode;
    Ok(())
}

fn set_message_block_length(cng: &mut CngState, handle: u64, length: u32) -> Result<(), u32> {
    let Some(key) = cng.keys.get_mut(&handle) else {
        return Err(
            if cng.providers.contains_key(&handle) || cng.hashes.contains_key(&handle) {
                STATUS_NOT_SUPPORTED
            } else {
                STATUS_INVALID_HANDLE
            },
        );
    };
    // Only the documented 8-bit default and full-block feedback are offered.
    if key.chaining != ChainingMode::Cfb
        || (length != CFB_DEFAULT_SEGMENT && length != AES_BLOCK_BYTES)
    {
        return Err(STATUS_NOT_SUPPORTED);
    }
    key.message_block = length;
    Ok(())
}

/// BCryptGenerateSymmetricKey creates one bounded AES key object in the
/// provider's chaining mode, which is CBC until the caller selects another.
#[allow(clippy::too_many_arguments)] // Preserves the documented BCrypt ABI.
pub(crate) fn bcrypt_generate_symmetric_key_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    algorithm_handle: u64,
    output: u64,
    object: u64,
    object_length: u32,
    secret: u64,
    secret_length: u32,
    flags: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let mut cng = state.cng.lock().expect("CNG state");
    let result = (|| {
        if flags as u32 != 0
            || output == 0
            || !memory.can_write(output, size_of::<u64>())
            || secret == 0
            || !matches!(secret_length, 16 | 24 | 32)
        {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let (algorithm, chaining) = {
            let opened = provider(&cng, algorithm_handle)?;
            (opened.algorithm, opened.chaining)
        };
        if algorithm != CngAlgorithm::Aes {
            return Err(STATUS_INVALID_HANDLE);
        }
        if (object == 0) != (object_length == 0) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let object_memory = if object == 0 {
            None
        } else {
            if object_length < AES_KEY_OBJECT_LENGTH
                || !memory.can_write(object, object_length as usize)
            {
                return Err(STATUS_BUFFER_TOO_SMALL);
            }
            Some((object, object_length))
        };
        if cng.keys.len() >= MAX_KEYS {
            return Err(STATUS_NO_MEMORY);
        }
        let mut key = SecretBytes::zeroed(secret_length as usize).ok_or(STATUS_NO_MEMORY)?;
        memory
            .read_bytes(secret, &mut key)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        let handle = next_token(&NEXT_KEY)?;
        memory
            .write_u64(output, handle)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        if let Some((address, length)) = object_memory {
            let mut marker = vec![0u8; length as usize];
            marker[..8].copy_from_slice(&handle.to_le_bytes());
            marker[8] = 3;
            memory
                .write_bytes(address, &marker)
                .map_err(|_| STATUS_INVALID_PARAMETER)?;
        }
        cng.keys.insert(
            handle,
            SymmetricKey {
                algorithm,
                chaining,
                message_block: CFB_DEFAULT_SEGMENT,
                key,
                object_memory,
            },
        );
        Ok(())
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}

struct AuthenticatedCipherInfo {
    nonce: [u8; GCM_NONCE_BYTES],
    aad: Vec<u8>,
    tag_address: u64,
}

/// Reads the caller's documented `BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO`
/// structure. Chained and in-progress calls are refused; only the one-shot
/// 12-byte-nonce and 16-byte-tag form is supported.
fn read_authenticated_cipher_info(
    memory: &GuestMemory,
    address: u64,
) -> Result<AuthenticatedCipherInfo, u32> {
    let invalid = STATUS_INVALID_PARAMETER;
    if address == 0 || !memory.can_read(address, AUTH_INFO_BYTES) {
        return Err(invalid);
    }
    let read_u32 = |offset: u64| {
        memory
            .read_u32(address + offset)
            .map_err(|_| STATUS_INVALID_PARAMETER)
    };
    let read_u64 = |offset: u64| {
        memory
            .read_u64(address + offset)
            .map_err(|_| STATUS_INVALID_PARAMETER)
    };
    if read_u32(0)? as usize != AUTH_INFO_BYTES || read_u32(4)? != AUTH_INFO_VERSION {
        return Err(invalid);
    }
    let nonce_address = read_u64(8)?;
    let nonce_length = read_u32(16)?;
    if nonce_address == 0
        || nonce_length as usize != GCM_NONCE_BYTES
        || !memory.can_read(nonce_address, GCM_NONCE_BYTES)
    {
        return Err(invalid);
    }
    let mut nonce = [0u8; GCM_NONCE_BYTES];
    memory
        .read_bytes(nonce_address, &mut nonce)
        .map_err(|_| STATUS_INVALID_PARAMETER)?;

    let aad_address = read_u64(24)?;
    let aad_length = read_u32(32)? as usize;
    if (aad_address == 0) != (aad_length == 0)
        || aad_length > MAX_AAD_BYTES
        || (aad_length != 0 && !memory.can_read(aad_address, aad_length))
    {
        return Err(invalid);
    }
    let mut aad = vec![0u8; aad_length];
    if aad_length != 0 {
        memory
            .read_bytes(aad_address, &mut aad)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
    }

    let tag_address = read_u64(40)?;
    if tag_address == 0 || read_u32(48)? != GCM_TAG_BYTES {
        return Err(invalid);
    }
    // Chained and in-progress authenticated calls need caller MAC state, which
    // this bounded one-shot implementation deliberately refuses.
    if read_u64(56)? != 0
        || read_u32(64)? != 0
        || read_u32(68)? != 0
        || read_u64(72)? != 0
        || read_u32(80)? != 0
    {
        return Err(STATUS_NOT_SUPPORTED);
    }
    Ok(AuthenticatedCipherInfo {
        nonce,
        aad,
        tag_address,
    })
}

fn gcm_seal(
    algorithm: CngAlgorithm,
    key: &[u8],
    nonce: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Option<(Vec<u8>, [u8; GCM_TAG_BYTES as usize])> {
    fn seal<C>(
        key: &[u8],
        nonce: &[u8],
        aad: &[u8],
        plaintext: &[u8],
    ) -> Option<(Vec<u8>, [u8; GCM_TAG_BYTES as usize])>
    where
        C: KeyInit + AeadInPlace + AeadCore<NonceSize = U12, TagSize = U16>,
    {
        let cipher = C::new_from_slice(key).ok()?;
        let mut buffer = plaintext.to_vec();
        let tag = cipher
            .encrypt_in_place_detached(Nonce::<U12>::from_slice(nonce), aad, &mut buffer)
            .ok()?;
        let mut tag_bytes = [0u8; GCM_TAG_BYTES as usize];
        tag_bytes.copy_from_slice(&tag);
        Some((buffer, tag_bytes))
    }
    match algorithm {
        CngAlgorithm::Aes if key.len() == 16 => seal::<Aes128Gcm>(key, nonce, aad, plaintext),
        CngAlgorithm::Aes if key.len() == 24 => seal::<Aes192Gcm>(key, nonce, aad, plaintext),
        CngAlgorithm::Aes if key.len() == 32 => seal::<Aes256Gcm>(key, nonce, aad, plaintext),
        _ => None,
    }
}

fn gcm_open(
    algorithm: CngAlgorithm,
    key: &[u8],
    nonce: &[u8],
    aad: &[u8],
    ciphertext: &[u8],
    tag: &[u8; GCM_TAG_BYTES as usize],
) -> Option<Vec<u8>> {
    fn open<C>(
        key: &[u8],
        nonce: &[u8],
        aad: &[u8],
        ciphertext: &[u8],
        tag: &[u8; GCM_TAG_BYTES as usize],
    ) -> Option<Vec<u8>>
    where
        C: KeyInit + AeadInPlace + AeadCore<NonceSize = U12, TagSize = U16>,
    {
        let cipher = C::new_from_slice(key).ok()?;
        let mut buffer = ciphertext.to_vec();
        cipher
            .decrypt_in_place_detached(
                Nonce::<U12>::from_slice(nonce),
                aad,
                &mut buffer,
                Tag::from_slice(tag),
            )
            .ok()?;
        Some(buffer)
    }
    match algorithm {
        CngAlgorithm::Aes if key.len() == 16 => open::<Aes128Gcm>(key, nonce, aad, ciphertext, tag),
        CngAlgorithm::Aes if key.len() == 24 => open::<Aes192Gcm>(key, nonce, aad, ciphertext, tag),
        CngAlgorithm::Aes if key.len() == 32 => open::<Aes256Gcm>(key, nonce, aad, ciphertext, tag),
        _ => None,
    }
}

/// The guest arguments `BCryptEncrypt` and `BCryptDecrypt` share.
struct CipherCall {
    input: u64,
    input_length: u32,
    padding: u64,
    iv: u64,
    iv_length: u32,
    output: u64,
    output_length: u32,
    result: u64,
    flags: u32,
}

/// Dispatch one call to the path of the key's chaining mode.
fn crypt(
    state: &ServicesState,
    memory: &mut GuestMemory,
    key_handle: u64,
    call: CipherCall,
    direction: Direction,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let cng = state.cng.lock().expect("CNG state");
    let result = (|| {
        if let Some(pair) = cng.pairs.get(&key_handle) {
            if call.iv != 0 || call.iv_length != 0 {
                return Err(STATUS_INVALID_PARAMETER);
            }
            let key = pair.material.as_ref().ok_or(STATUS_INVALID_HANDLE)?;
            return asymmetric::rsa_crypt(
                memory,
                key,
                asymmetric::EncryptionCall {
                    input: call.input,
                    input_len: call.input_length,
                    padding: call.padding,
                    output: call.output,
                    output_len: call.output_length,
                    result: call.result,
                    flags: call.flags,
                },
                matches!(direction, Direction::Decrypt),
            );
        }
        let key = cng.keys.get(&key_handle).ok_or(STATUS_INVALID_HANDLE)?;
        if key.algorithm != CngAlgorithm::Aes {
            return Err(STATUS_NOT_SUPPORTED);
        }
        let mode = match key.chaining {
            ChainingMode::Gcm => return crypt_authenticated(memory, key, &call, direction),
            ChainingMode::Ecb => Mode::Ecb,
            ChainingMode::Cbc => Mode::Cbc,
            ChainingMode::Cfb => Mode::Cfb {
                segment: key.message_block as usize,
            },
        };
        crypt_blocks(memory, key, mode, &call, direction)
    })();
    status(result.err().unwrap_or(STATUS_SUCCESS))
}

/// One ECB, CBC or CFB operation. Guest output, `pbIV` and `pcbResult` are
/// written only once the whole operation is known to succeed.
fn crypt_blocks(
    memory: &mut GuestMemory,
    key: &SymmetricKey,
    mode: Mode,
    call: &CipherCall,
    direction: Direction,
) -> Result<(), u32> {
    let length = call.input_length as usize;
    if call.flags & !BCRYPT_BLOCK_PADDING != 0
        // pPaddingInfo belongs to asymmetric and authenticated operations.
        || call.padding != 0
        || call.result == 0
        || !memory.can_write(call.result, 4)
        || length > MAX_CIPHER_BYTES
        || (call.input == 0 && (length != 0 || call.output == 0))
    {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let iv_is_well_formed = if call.iv == 0 {
        call.iv_length == 0
    } else {
        mode.uses_iv() && call.iv_length as usize == BLOCK && memory.can_read(call.iv, BLOCK)
    };
    if !iv_is_well_formed {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let padded = call.flags & BCRYPT_BLOCK_PADDING != 0;
    if padded && matches!(mode, Mode::Cfb { .. }) {
        return Err(STATUS_NOT_SUPPORTED);
    }
    let adds_padding = padded && direction == Direction::Encrypt;
    let removes_padding = padded && direction == Direction::Decrypt;
    if (!padded && !length.is_multiple_of(mode.unit()))
        || (removes_padding && (length == 0 || !length.is_multiple_of(BLOCK)))
    {
        return Err(STATUS_INVALID_BUFFER_SIZE);
    }
    let produced = if adds_padding {
        modes::padded_length(length)
    } else {
        length
    };
    // A size query needs the IV and the data only when the answer depends on
    // them, which is the case when padding has to be removed.
    let size_query = call.output == 0;
    if size_query && !removes_padding {
        return memory
            .write_u32(call.result, produced as u32)
            .map_err(|_| STATUS_INVALID_PARAMETER);
    }
    if mode.uses_iv() && (call.iv == 0 || (!size_query && !memory.can_write(call.iv, BLOCK))) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut chain = [0u8; BLOCK];
    if call.iv != 0 {
        memory
            .read_bytes(call.iv, &mut chain)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
    }
    let mut buffer = SecretBytes::zeroed(produced).ok_or(STATUS_NO_MEMORY)?;
    if length != 0 {
        memory
            .read_bytes(call.input, &mut buffer[..length])
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
    }
    if adds_padding {
        modes::pad(&mut buffer, length);
    }
    let cipher = BlockCipher::new(&key.key).ok_or(STATUS_INVALID_PARAMETER)?;
    modes::transform(&cipher, mode, direction, &mut chain, &mut buffer);
    let visible = if removes_padding {
        let last = buffer.last_chunk::<BLOCK>().ok_or(STATUS_DATA_ERROR)?;
        buffer.len() - modes::padding_length(last).ok_or(STATUS_DATA_ERROR)?
    } else {
        buffer.len()
    };
    if !size_query {
        if (call.output_length as usize) < visible {
            return Err(STATUS_BUFFER_TOO_SMALL);
        }
        if !memory.can_write(call.output, visible) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        memory
            .write_bytes(call.output, &buffer[..visible])
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        if mode.uses_iv() {
            memory
                .write_bytes(call.iv, &chain)
                .map_err(|_| STATUS_INVALID_PARAMETER)?;
        }
    }
    memory
        .write_u32(call.result, visible as u32)
        .map_err(|_| STATUS_INVALID_PARAMETER)
}

/// Shared one-shot authenticated encryption and decryption.
fn crypt_authenticated(
    memory: &mut GuestMemory,
    key: &SymmetricKey,
    call: &CipherCall,
    direction: Direction,
) -> Result<(), u32> {
    let CipherCall {
        input,
        input_length,
        padding,
        iv,
        iv_length,
        output,
        output_length,
        result,
        flags,
    } = *call;
    let decrypt = direction == Direction::Decrypt;
    if flags != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if padding == 0 {
        return Err(STATUS_NOT_SUPPORTED);
    }
    // The GCM nonce travels in the authenticated cipher info, not in pbIV.
    if iv != 0 || iv_length != 0 {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let info = read_authenticated_cipher_info(memory, padding)?;
    let length = input_length as usize;
    if length > MAX_CIPHER_BYTES || (input == 0 && length != 0) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    if result == 0 || !memory.can_write(result, 4) {
        return Err(STATUS_INVALID_PARAMETER);
    }

    // Authentication tag output or input storage must be usable before any
    // guest-visible state changes.
    if decrypt {
        if !memory.can_read(info.tag_address, GCM_TAG_BYTES as usize) {
            return Err(STATUS_INVALID_PARAMETER);
        }
    } else if !memory.can_write(info.tag_address, GCM_TAG_BYTES as usize) {
        return Err(STATUS_INVALID_PARAMETER);
    }

    // A null pbOutput asks for the required plaintext or ciphertext size.
    // With a null pbInput as well, the documented authenticated-mode call
    // instead processes zero-length data and returns the tag.
    if output == 0 && input != 0 {
        memory
            .write_u32(result, input_length)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        return Ok(());
    }

    let mut buffer = vec![0u8; length];
    if length != 0 {
        memory
            .read_bytes(input, &mut buffer)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
    }
    if output != 0 && (output_length < input_length || !memory.can_write(output, length)) {
        return Err(STATUS_BUFFER_TOO_SMALL);
    }
    if decrypt {
        let mut tag = [0u8; GCM_TAG_BYTES as usize];
        memory
            .read_bytes(info.tag_address, &mut tag)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        let Some(plaintext) = gcm_open(
            key.algorithm,
            &key.key,
            &info.nonce,
            &info.aad,
            &buffer,
            &tag,
        ) else {
            return Err(STATUS_AUTH_TAG_MISMATCH);
        };
        if output != 0 {
            memory
                .write_bytes(output, &plaintext)
                .map_err(|_| STATUS_INVALID_PARAMETER)?;
        }
    } else {
        let Some((ciphertext, tag)) =
            gcm_seal(key.algorithm, &key.key, &info.nonce, &info.aad, &buffer)
        else {
            return Err(STATUS_INVALID_PARAMETER);
        };
        if output != 0 {
            memory
                .write_bytes(output, &ciphertext)
                .map_err(|_| STATUS_INVALID_PARAMETER)?;
        }
        memory
            .write_bytes(info.tag_address, &tag)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
    }
    memory
        .write_u32(result, input_length)
        .map_err(|_| STATUS_INVALID_PARAMETER)?;
    Ok(())
}

/// BCryptEncrypt encrypts with the key's ECB, CBC, CFB or GCM chaining mode.
#[allow(clippy::too_many_arguments)] // Preserves the documented BCrypt ABI.
pub(crate) fn bcrypt_encrypt_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    key_handle: u64,
    input: u64,
    input_length: u32,
    padding: u64,
    iv: u64,
    iv_length: u32,
    output: u64,
    output_length: u32,
    result: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    let call = CipherCall {
        input,
        input_length,
        padding,
        iv,
        iv_length,
        output,
        output_length,
        result,
        flags: flags as u32,
    };
    crypt(state, memory, key_handle, call, Direction::Encrypt)
}

/// BCryptDecrypt reverses `BCryptEncrypt`, verifying the tag under GCM.
#[allow(clippy::too_many_arguments)] // Preserves the documented BCrypt ABI.
pub(crate) fn bcrypt_decrypt_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    key_handle: u64,
    input: u64,
    input_length: u32,
    padding: u64,
    iv: u64,
    iv_length: u32,
    output: u64,
    output_length: u32,
    result: u64,
    flags: u64,
) -> Result<u64, ExitReason> {
    let call = CipherCall {
        input,
        input_length,
        padding,
        iv,
        iv_length,
        output,
        output_length,
        result,
        flags: flags as u32,
    };
    crypt(state, memory, key_handle, call, Direction::Decrypt)
}

/// BCryptDestroyKey destroys one key handle and scrubs its secret and
/// caller-supplied key-object memory.
pub(crate) fn bcrypt_destroy_key_typed(
    state: &ServicesState,
    memory: &mut GuestMemory,
    key_handle: u64,
) -> Result<u64, ExitReason> {
    if exiting(state) {
        return status(STATUS_PROCESS_IS_TERMINATING);
    }
    let mut cng = state.cng.lock().expect("CNG state");
    if cng.pairs.remove(&key_handle).is_some() {
        return status(STATUS_SUCCESS);
    }
    // Dropping the removed key wipes its secret.
    let Some(key) = cng.keys.remove(&key_handle) else {
        return status(STATUS_INVALID_HANDLE);
    };
    if let Some((address, length)) = key.object_memory {
        let _ = memory.write_bytes(address, &vec![0; length as usize]);
    }
    status(STATUS_SUCCESS)
}
