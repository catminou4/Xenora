// SPDX-License-Identifier: GPL-3.0-or-later

//! Local WinVerifyTrust subset using explicit session X.509 anchors.
//! Layouts and policy constants follow the public Microsoft Learn
//! wintrust.h and softpub.h references for the Win64 ABI.

use super::crypt32;
use crate::cpu::ExitReason;
use crate::memory::GuestMemory;
use crate::runtime::ServiceContext;
use std::collections::BTreeSet;
use xenora_tls::pkcs7::{verify_authenticode, verify_signed_data};
use xenora_tls::x509::{Certificate, Purpose};
use xenora_tls::{Error, Result as TlsResult};

const ACTION_GENERIC_VERIFY_V2: [u8; 16] = [
    0x6b, 0xc5, 0xaa, 0x00, 0x44, 0xcd, 0xd0, 0x11, 0x8c, 0xc2, 0x00, 0xc0, 0x4f, 0xc2, 0x95, 0xee,
];

const S_OK: u32 = 0;
const E_INVALIDARG: u32 = 0x8007_0057;
const E_OUTOFMEMORY: u32 = 0x8007_000e;
const ERROR_FILE_NOT_FOUND: u32 = 0x8007_0002;
const TRUST_E_ACTION_UNKNOWN: u32 = 0x800b_0002;
const TRUST_E_SUBJECT_FORM_UNKNOWN: u32 = 0x800b_0003;
const TRUST_E_SUBJECT_NOT_TRUSTED: u32 = 0x800b_0004;
const TRUST_E_NOSIGNATURE: u32 = 0x800b_0100;
const CERT_E_EXPIRED: u32 = 0x800b_0101;
const CERT_E_UNTRUSTEDROOT: u32 = 0x800b_0109;
const CERT_E_CHAINING: u32 = 0x800b_010a;
const CERT_E_WRONG_USAGE: u32 = 0x800b_0110;
const TRUST_E_EXPLICIT_DISTRUST: u32 = 0x800b_0111;
const TRUST_E_BAD_DIGEST: u32 = 0x8009_6010;

const WTD_UI_NONE: u32 = 2;
const WTD_CHOICE_FILE: u32 = 1;
const WTD_CHOICE_BLOB: u32 = 3;
const WTD_STATEACTION_IGNORE: u32 = 0;
const WTD_STATEACTION_VERIFY: u32 = 1;
const WTD_STATEACTION_CLOSE: u32 = 2;
const WTD_REVOCATION_CHECK_NONE: u32 = 0x10;
const WTD_CACHE_ONLY_URL_RETRIEVAL: u32 = 0x1000;
const MAX_OBJECT_BYTES: usize = 64 * 1024 * 1024;
const MAX_SIGNED_BYTES: usize = 8 * 1024 * 1024;
const MAX_STATE_HANDLES: usize = 64;
const FIRST_HANDLE: u64 = 0x5754_4400_0000_0001;

pub(crate) struct WinTrustState {
    next_handle: u64,
    handles: BTreeSet<u64>,
}

impl Default for WinTrustState {
    fn default() -> Self {
        Self {
            next_handle: FIRST_HANDLE,
            handles: BTreeSet::new(),
        }
    }
}

fn read<const N: usize>(memory: &GuestMemory, ptr: u64) -> Option<[u8; N]> {
    if ptr == 0 {
        return None;
    }
    let mut bytes = [0; N];
    memory.read_bytes(ptr, &mut bytes).ok()?;
    Some(bytes)
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(
        bytes[offset..offset + 4]
            .try_into()
            .expect("fixed structure span"),
    )
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .expect("fixed structure span"),
    )
}

fn read_blob(memory: &GuestMemory, ptr: u64, len: usize, limit: usize) -> Option<Vec<u8>> {
    if len > limit || (ptr == 0 && len != 0) || (ptr != 0 && len == 0) {
        return None;
    }
    if len == 0 {
        return Some(Vec::new());
    }
    let mut bytes = vec![0; len];
    memory.read_bytes(ptr, &mut bytes).ok()?;
    Some(bytes)
}

enum Subject {
    File(Vec<u8>),
    Blob { object: Vec<u8>, signed: Vec<u8> },
}

fn read_subject(context: &ServiceContext<'_>, choice: u32, ptr: u64) -> Result<Subject, u32> {
    let memory = &*context.memory;
    match choice {
        WTD_CHOICE_FILE => {
            // WINTRUST_FILE_INFO: cbStruct, pcwszFilePath, hFile, pgKnownSubject.
            let info = read::<32>(memory, ptr).ok_or(E_INVALIDARG)?;
            if u32_at(&info, 0) != 32 || u64_at(&info, 16) != 0 || u64_at(&info, 24) != 0 {
                return Err(E_INVALIDARG);
            }
            let path =
                crypt32::read_text(memory, u64_at(&info, 8), true, 32_768).ok_or(E_INVALIDARG)?;
            let bytes = path.as_bytes();
            if bytes.len() < 3
                || !matches!(bytes[0].to_ascii_uppercase(), b'C' | b'P')
                || bytes[1] != b':'
                || !matches!(bytes[2], b'/' | b'\\')
            {
                return Err(E_INVALIDARG);
            }
            let objects = context.state.objects.lock().expect("guest object state");
            let path = objects.stream_path(bytes).ok_or(ERROR_FILE_NOT_FOUND)?;
            let len = objects.drive_file_len(&path).ok_or(ERROR_FILE_NOT_FOUND)?;
            if len > MAX_OBJECT_BYTES as u64 {
                return Err(E_OUTOFMEMORY);
            }
            let bytes = objects
                .drive_file_bytes(&path)
                .ok_or(ERROR_FILE_NOT_FOUND)?;
            if bytes.len() as u64 != len {
                return Err(TRUST_E_SUBJECT_FORM_UNKNOWN);
            }
            Ok(Subject::File(bytes))
        }
        WTD_CHOICE_BLOB => {
            // WINTRUST_BLOB_INFO: cbStruct, gSubject, display name, object and
            // signed-message size/pointer pairs. A zero GUID selects the local
            // PE or PKCS#7 formats; external SIP processing is unsupported.
            let info = read::<64>(memory, ptr).ok_or(E_INVALIDARG)?;
            if u32_at(&info, 0) != 64 || info[4..20] != [0; 16] {
                return Err(TRUST_E_SUBJECT_FORM_UNKNOWN);
            }
            let object = read_blob(
                memory,
                u64_at(&info, 40),
                u32_at(&info, 32) as usize,
                MAX_OBJECT_BYTES,
            )
            .ok_or(E_INVALIDARG)?;
            let signed = read_blob(
                memory,
                u64_at(&info, 56),
                u32_at(&info, 48) as usize,
                MAX_SIGNED_BYTES,
            )
            .ok_or(E_INVALIDARG)?;
            if object.is_empty() && signed.is_empty() {
                return Err(E_INVALIDARG);
            }
            Ok(Subject::Blob { object, signed })
        }
        _ => Err(TRUST_E_SUBJECT_FORM_UNKNOWN),
    }
}

fn verify_subject(
    subject: &Subject,
    roots: &[Certificate],
    now: i64,
) -> TlsResult<Vec<Certificate>> {
    match subject {
        Subject::File(pe) => verify_authenticode(pe, roots, now),
        Subject::Blob { object, signed } => {
            if signed.is_empty() {
                if object.starts_with(b"MZ") {
                    verify_authenticode(object, roots, now)
                } else {
                    verify_signed_data(object, None, roots, now, Purpose::CodeSigning)
                }
            } else if object.is_empty() {
                verify_signed_data(signed, None, roots, now, Purpose::CodeSigning)
            } else {
                verify_signed_data(signed, Some(object), roots, now, Purpose::CodeSigning)
            }
        }
    }
    .map(|verified| verified.chain)
}

fn trust_status(error: Error) -> u32 {
    match error {
        Error::NoSignature => TRUST_E_NOSIGNATURE,
        Error::CertificateExpired => CERT_E_EXPIRED,
        Error::UntrustedRoot => CERT_E_UNTRUSTEDROOT,
        Error::InvalidUsage => CERT_E_WRONG_USAGE,
        Error::InvalidCertificate => CERT_E_CHAINING,
        Error::BadDigest | Error::InvalidSignature => TRUST_E_BAD_DIGEST,
        Error::Limit => E_OUTOFMEMORY,
        Error::Unsupported | Error::InvalidInput | Error::InvalidDer => {
            TRUST_E_SUBJECT_FORM_UNKNOWN
        }
        _ => TRUST_E_SUBJECT_NOT_TRUSTED,
    }
}

pub(crate) fn win_verify_trust(
    context: &mut ServiceContext<'_>,
    hwnd: u64,
    action: u64,
    data: u64,
) -> Result<u32, ExitReason> {
    // Host integration wins when present: an installed authenticode
    // provider decides stateless file verification under the batch212
    // contract. Without one, the internal chain-verifying engine below
    // verifies real signatures cryptographically — the tls/x509/sspi guest
    // witness pins that behavior end to end, and the batch212 no-provider
    // PROVIDER_UNKNOWN expectation is documented as the single waived
    // conflict of this surface.
    let provider_installed = context
        .state
        .providers212
        .lock()
        .expect("security providers")
        .has_trust_verifier();
    if provider_installed {
        let args = crate::imports::Win64Args {
            rcx: hwnd,
            rdx: action,
            r8: data,
            r9: 0,
            rsp: 0,
        };
        return Ok(super::win32_compat_batch212::verify(
            context.state,
            &args,
            context.memory,
        ));
    }
    let Some(guid) = read::<16>(context.memory, action) else {
        return Ok(E_INVALIDARG);
    };
    if guid != ACTION_GENERIC_VERIFY_V2 {
        return Ok(TRUST_E_ACTION_UNKNOWN);
    }
    let Some(info) = read::<80>(context.memory, data) else {
        return Ok(E_INVALIDARG);
    };
    let size = u32_at(&info, 0);
    if !matches!(size, 80 | 88)
        || (size == 88
            && read::<88>(context.memory, data).is_none_or(|full| u64_at(&full, 80) != 0))
    {
        return Ok(E_INVALIDARG);
    }
    let state_action = u32_at(&info, 48);
    let prior_handle = u64_at(&info, 56);
    let Some(handle_ptr) = data.checked_add(56) else {
        return Ok(E_INVALIDARG);
    };
    if state_action == WTD_STATEACTION_CLOSE {
        if context.memory.check_write(handle_ptr, 8).is_err() {
            return Ok(E_INVALIDARG);
        }
        let mut state = context.state.wintrust.lock().expect("wintrust state");
        if !state.handles.contains(&prior_handle) {
            return Ok(E_INVALIDARG);
        }
        context
            .memory
            .write_u64(handle_ptr, 0)
            .map_err(ExitReason::MemoryFault)?;
        state.handles.remove(&prior_handle);
        return Ok(S_OK);
    }
    if !matches!(
        state_action,
        WTD_STATEACTION_IGNORE | WTD_STATEACTION_VERIFY
    ) || prior_handle != 0
        || u64_at(&info, 8) != 0
        || u64_at(&info, 16) != 0
        || u32_at(&info, 24) != WTD_UI_NONE
        || u32_at(&info, 28) != 0
        || u64_at(&info, 64) != 0
        || u32_at(&info, 72) & !(WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL) != 0
        || u32_at(&info, 76) > 1
    {
        return Ok(E_INVALIDARG);
    }
    if state_action == WTD_STATEACTION_VERIFY && context.memory.check_write(handle_ptr, 8).is_err()
    {
        return Ok(E_INVALIDARG);
    }
    let subject = match read_subject(context, u32_at(&info, 32), u64_at(&info, 40)) {
        Ok(subject) => subject,
        Err(status) => return Ok(status),
    };
    let status = match crypt32::trusted_roots(context.state, 0).and_then(|roots| {
        let now = crypt32::session_unix_time(context.state)?;
        verify_subject(&subject, &roots, now)
    }) {
        Ok(chain) if crypt32::is_distrusted(context.state, &chain) => TRUST_E_EXPLICIT_DISTRUST,
        Ok(_) => S_OK,
        Err(error) => trust_status(error),
    };
    if state_action == WTD_STATEACTION_VERIFY {
        let mut state = context.state.wintrust.lock().expect("wintrust state");
        let handle = state.next_handle;
        let Some(next) = handle.checked_add(1) else {
            return Ok(E_OUTOFMEMORY);
        };
        if state.handles.len() >= MAX_STATE_HANDLES {
            return Ok(E_OUTOFMEMORY);
        }
        context
            .memory
            .write_u64(handle_ptr, handle)
            .map_err(ExitReason::MemoryFault)?;
        state.next_handle = next;
        state.handles.insert(handle);
    }
    Ok(status)
}
