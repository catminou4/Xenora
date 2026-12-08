// SPDX-License-Identifier: GPL-3.0-or-later
//! Local Schannel SSPI adapter for TLS 1.2 and TLS 1.3, using explicit guest
//! trust anchors and synthetic credentials. Public Win64 layouts follow sspi.h
//! and schannel.h.
//!
//! Post-handshake TLS 1.3 messages follow the documented `DecryptMessage`
//! contract: `SEC_I_RENEGOTIATE`, then `InitializeSecurityContext` or
//! `AcceptSecurityContext`. Microsoft documents no way to request a KeyUpdate;
//! Xenora maps `ApplyControlToken(SCHANNEL_RENEGOTIATE)` to one. Ed25519
//! credentials are a Xenora extension.
#![allow(clippy::too_many_arguments)]

use super::crypt32;
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, PROCESS_HEAP};
use crate::runtime::ServiceContext;
use std::collections::{BTreeMap, BTreeSet};
use xenora_tls::Error;
use xenora_tls::negotiate::{Connection, TLS13, Versions};
use xenora_tls::pk::SigningKey;
use xenora_tls::tls13::{
    self, ClientAuth, ClientConfig, GROUP_X25519, Identity, MAX_PLAINTEXT, ServerConfig, Session,
    Suite,
};
use xenora_tls::x509::Certificate;

type Outcome = Result<u32, ExitReason>;
const OK: u32 = 0;
const CONTINUE: u32 = 0x0009_0312;
const CONTEXT_EXPIRED: u32 = 0x0009_0317;
const RENEGOTIATE: u32 = 0x0009_0321;
const CONTEXT_EXPIRED_ERROR: u32 = 0x8009_0317;
const INSUFFICIENT_MEMORY: u32 = 0x8009_0300;
const INVALID_HANDLE: u32 = 0x8009_0301;
const UNSUPPORTED: u32 = 0x8009_0302;
const INTERNAL_ERROR: u32 = 0x8009_0304;
const PACKAGE_NOT_FOUND: u32 = 0x8009_0305;
const INVALID_TOKEN: u32 = 0x8009_0308;
const NO_CREDENTIALS: u32 = 0x8009_030e;
const INCOMPLETE_MESSAGE: u32 = 0x8009_0318;
const BUFFER_TOO_SMALL: u32 = 0x8009_0321;
const WRONG_PRINCIPAL: u32 = 0x8009_0322;
const UNTRUSTED_ROOT: u32 = 0x8009_0325;
const ILLEGAL_MESSAGE: u32 = 0x8009_0326;
const CERT_UNKNOWN: u32 = 0x8009_0327;
const CERT_EXPIRED: u32 = 0x8009_0328;
const DECRYPT_FAILURE: u32 = 0x8009_0330;
const APPLICATION_PROTOCOL_MISMATCH: u32 = 0x8009_0367;
const CRED_COOKIE: u64 = 0x5353_5049_4352_4544;
const CTX_COOKIE: u64 = 0x5353_5049_4354_5854;
const MAX_HANDLES: usize = 64;
const MAX_ALLOCATIONS: usize = 256;
const MAX_TOKEN: usize = 1024 * 1024;
const MAX_BUFFERS: usize = 16;
const EMPTY: u32 = 0;
const DATA: u32 = 1;
const TOKEN: u32 = 2;
const MISSING: u32 = 4;
const EXTRA: u32 = 5;
const STREAM_TRAILER: u32 = 6;
const STREAM_HEADER: u32 = 7;
const APPLICATION_PROTOCOLS: u32 = 18;
const MAX_SESSIONS: usize = 32;
const PROTOCOL_TLS12_SERVER: u32 = 0x400;
const PROTOCOL_TLS12_CLIENT: u32 = 0x800;
const PROTOCOL_TLS13_SERVER: u32 = 0x1000;
const PROTOCOL_TLS13_CLIENT: u32 = 0x2000;
const PROTOCOLS: u32 = 0x3c00;
const MUTUAL_AUTH: u32 = 2;
const ALLOCATE_MEMORY: u32 = 0x100;
const INBOUND: u32 = 1;
const OUTBOUND: u32 = 2;

/// Protocol and cipher limits chosen by the credential structure.
#[derive(Clone)]
struct Policy {
    /// `grbitEnabledProtocols` bits this adapter implements.
    protocols: u32,
    suites: Vec<Suite>,
    /// The only TLS 1.2 suites use AES-128.
    tls12_cipher: bool,
    /// Session tickets are issued and offered.
    reconnect: bool,
}
impl Policy {
    fn versions(&self, server: bool) -> Versions {
        let (old, new) = if server {
            (PROTOCOL_TLS12_SERVER, PROTOCOL_TLS13_SERVER)
        } else {
            (PROTOCOL_TLS12_CLIENT, PROTOCOL_TLS13_CLIENT)
        };
        Versions {
            tls12: self.protocols & old != 0 && self.tls12_cipher,
            tls13: self.protocols & new != 0 && !self.suites.is_empty(),
        }
    }
}
#[derive(Clone)]
struct Credentials {
    usage: u32,
    roots: Vec<Certificate>,
    material: Option<(Vec<Certificate>, SigningKey)>,
    policy: Policy,
    /// Scopes tickets to the server identity that issued them.
    ticket_key: [u8; 32],
}
#[derive(Clone)]
struct ContextEntry {
    server: bool,
    credential: u64,
    tls: Connection,
    shutdown: bool,
    shutdown_sent: bool,
    /// `ApplyControlToken` asked for a KeyUpdate.
    key_update: bool,
    /// `DecryptMessage` returned `SEC_I_RENEGOTIATE`.
    post_handshake: bool,
    /// The client's session cache name, when tickets are allowed.
    cache_name: Option<String>,
    /// The identifier of the offered cached session.
    offered: Option<[u8; 32]>,
    session_id: [u8; 32],
}

#[derive(Clone)]
struct CachedSession {
    session: Session,
    id: [u8; 32],
}

#[derive(Default)]
pub(crate) struct SspiState {
    next: u64,
    credentials: BTreeMap<u64, Credentials>,
    contexts: BTreeMap<u64, ContextEntry>,
    allocations: BTreeSet<u64>,
    /// Client tickets by credential handle and server name (SNI).
    sessions: BTreeMap<(u64, String), CachedSession>,
}
impl SspiState {
    fn next_handle(&mut self) -> Option<u64> {
        self.next = self.next.checked_add(1)?;
        Some(self.next)
    }
    fn remember(&mut self, entry: &mut ContextEntry) {
        let (Some(session), Some(name)) = (entry.tls.take_session(), &entry.cache_name) else {
            return;
        };
        let key = (entry.credential, name.clone());
        if self.sessions.len() >= MAX_SESSIONS
            && !self.sessions.contains_key(&key)
            && let Some(oldest) = self.sessions.keys().next().cloned()
        {
            self.sessions.remove(&oldest);
        }
        self.sessions.insert(
            key,
            CachedSession {
                session,
                id: entry.session_id,
            },
        );
    }
}

fn status(error: Error) -> u32 {
    match error {
        Error::IncompleteMessage => INCOMPLETE_MESSAGE,
        Error::WrongPrincipal => WRONG_PRINCIPAL,
        Error::UntrustedRoot => UNTRUSTED_ROOT,
        Error::CertificateExpired => CERT_EXPIRED,
        Error::InvalidCertificate | Error::InvalidUsage => CERT_UNKNOWN,
        Error::InvalidKey | Error::CertificateRequired => NO_CREDENTIALS,
        Error::Closed => CONTEXT_EXPIRED_ERROR,
        Error::Unsupported => UNSUPPORTED,
        Error::Limit => INSUFFICIENT_MEMORY,
        Error::NoApplicationProtocol => APPLICATION_PROTOCOL_MISMATCH,
        Error::PeerAlert(alert) => match alert {
            20 | 51 => DECRYPT_FAILURE,
            42 | 43 | 46 => CERT_UNKNOWN,
            45 => CERT_EXPIRED,
            48 => UNTRUSTED_ROOT,
            70 => UNSUPPORTED,
            116 => NO_CREDENTIALS,
            120 => APPLICATION_PROTOCOL_MISMATCH,
            _ => ILLEGAL_MESSAGE,
        },
        _ => ILLEGAL_MESSAGE,
    }
}
fn read<const N: usize>(memory: &GuestMemory, address: u64) -> Option<[u8; N]> {
    if address == 0 {
        return None;
    }
    let mut data = [0; N];
    memory.read_bytes(address, &mut data).ok()?;
    Some(data)
}
fn le32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("layout field"))
}
fn le64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("layout field"))
}
fn can_write(memory: &GuestMemory, at: u64, size: usize) -> bool {
    at != 0 && memory.check_write(at, size).is_ok()
}
fn optional_write(memory: &GuestMemory, at: u64, size: usize) -> bool {
    at == 0 || can_write(memory, at, size)
}
fn write(memory: &mut GuestMemory, at: u64, bytes: &[u8]) -> Result<(), ExitReason> {
    memory
        .write_bytes(at, bytes)
        .map_err(ExitReason::MemoryFault)
}
fn write_u32(memory: &mut GuestMemory, at: u64, value: u32) -> Result<(), ExitReason> {
    if at == 0 {
        return Ok(());
    }
    write(memory, at, &value.to_le_bytes())
}
fn write_u64(memory: &mut GuestMemory, at: u64, value: u64) -> Result<(), ExitReason> {
    if at == 0 {
        return Ok(());
    }
    write(memory, at, &value.to_le_bytes())
}
fn read_handle(memory: &GuestMemory, at: u64, kind: u64) -> Option<u64> {
    let data = read::<16>(memory, at)?;
    let id = le64(&data, 0);
    (id != 0 && le64(&data, 8) == kind).then_some(id)
}
fn write_handle(memory: &mut GuestMemory, at: u64, id: u64, kind: u64) -> Result<(), ExitReason> {
    let mut data = [0; 16];
    data[..8].copy_from_slice(&id.to_le_bytes());
    data[8..].copy_from_slice(&kind.to_le_bytes());
    write(memory, at, &data)
}
fn string(memory: &GuestMemory, address: u64, wide: bool) -> Option<String> {
    if wide {
        let mut result = Vec::new();
        for i in 0..256u64 {
            let unit = u16::from_le_bytes(read(memory, address.checked_add(i * 2)?)?);
            if unit == 0 {
                return String::from_utf16(&result).ok();
            }
            result.push(unit);
        }
    } else {
        let mut result = Vec::new();
        for i in 0..256u64 {
            let byte = read::<1>(memory, address.checked_add(i)?)?[0];
            if byte == 0 {
                return String::from_utf8(result).ok();
            }
            result.push(byte);
        }
    }
    None
}

struct CredentialInput {
    cert: u64,
    root: u64,
    policy: Policy,
}

fn cipher_strength(suite: Suite) -> u32 {
    match suite {
        Suite::Aes128GcmSha256 => 128,
        Suite::Aes256GcmSha384 | Suite::Chacha20Poly1305Sha256 => 256,
    }
}

/// `TLS_PARAMETERS` of `SCH_CREDENTIALS`: disabled protocols and ciphers. Any
/// restriction this adapter cannot honour rejects the credential.
fn tls_parameters(memory: &GuestMemory, address: u64, policy: &mut Policy) -> Option<()> {
    let parameters = read::<40>(memory, address)?;
    if le32(&parameters, 0) != 0 || le64(&parameters, 8) != 0 || le32(&parameters, 32) > 1 {
        return None;
    }
    policy.protocols &= !le32(&parameters, 16);
    let count = le32(&parameters, 20);
    if count > 8 {
        return None;
    }
    for index in 0..u64::from(count) {
        let at = le64(&parameters, 24).checked_add(index * 48)?;
        let setting = read::<48>(memory, at)?;
        let length = usize::from(u16::from_le_bytes([setting[8], setting[9]]));
        // Cipher usage only, with no chaining mode or key length qualifier.
        if le32(&setting, 0) != 2
            || le32(&setting, 24) != 0
            || le32(&setting, 40) != 0
            || le32(&setting, 44) != 0
            || length > 64
            || !length.is_multiple_of(2)
        {
            return None;
        }
        let mut bytes = vec![0; length];
        memory.read_bytes(le64(&setting, 16), &mut bytes).ok()?;
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        match String::from_utf16(&units).ok()?.as_str() {
            "AES" => {
                policy.tls12_cipher = false;
                policy
                    .suites
                    .retain(|suite| *suite == Suite::Chacha20Poly1305Sha256);
            }
            "CHACHA20_POLY1305" => policy
                .suites
                .retain(|suite| *suite != Suite::Chacha20Poly1305Sha256),
            _ => return None,
        }
    }
    Some(())
}

fn parse_credentials(memory: &GuestMemory, address: u64, usage: u32) -> Option<CredentialInput> {
    let mut policy = Policy {
        protocols: PROTOCOLS,
        suites: Suite::ALL.to_vec(),
        tls12_cipher: true,
        reconnect: true,
    };
    if address == 0 {
        return (usage == OUTBOUND).then_some(CredentialInput {
            cert: 0,
            root: 0,
            policy,
        });
    }
    let version = le32(&read::<4>(memory, address)?, 0);
    let (count, certs, root, flags) = match version {
        4 => {
            let cred = read::<80>(memory, address)?;
            let (minimum, maximum) = (le32(&cred, 60), le32(&cred, 64));
            if le32(&cred, 24) != 0
                || le32(&cred, 40) != 0
                || le32(&cred, 76) != 0
                || minimum > 256
                || (maximum != 0 && maximum < 128)
            {
                return None;
            }
            if le32(&cred, 56) != 0 {
                policy.protocols &= le32(&cred, 56);
            }
            let allowed = |bits: u32| bits >= minimum && (maximum == 0 || bits <= maximum);
            policy
                .suites
                .retain(|suite| allowed(cipher_strength(*suite)));
            policy.tls12_cipher = allowed(128);
            (
                le32(&cred, 4),
                le64(&cred, 8),
                le64(&cred, 16),
                le32(&cred, 72),
            )
        }
        5 => {
            let cred = read::<72>(memory, address)?;
            if le32(&cred, 4) != 0 || le32(&cred, 32) != 0 || le32(&cred, 56) > 1 {
                return None;
            }
            if le32(&cred, 56) == 1 {
                tls_parameters(memory, le64(&cred, 64), &mut policy)?;
            }
            (
                le32(&cred, 8),
                le64(&cred, 16),
                le64(&cred, 24),
                le32(&cred, 52),
            )
        }
        _ => return None,
    };
    // Only automatic validation and selection flags supported by local peers.
    // No manual-validation or hostname-check bypasses.
    if count > 1 || flags & !(0x2 | 0x10 | 0x20 | 0x80 | 0x400000) != 0 {
        return None;
    }
    // SCH_CRED_DISABLE_RECONNECTS.
    policy.reconnect = flags & 0x80 == 0;
    // Each requested direction needs at least one implemented protocol.
    for (bit, server) in [(INBOUND, true), (OUTBOUND, false)] {
        let versions = policy.versions(server);
        if usage & bit != 0 && !versions.tls12 && !versions.tls13 {
            return None;
        }
    }
    let cert = if count == 1 {
        le64(&read::<8>(memory, certs)?, 0)
    } else {
        0
    };
    if count == 1 && cert == 0 || usage & INBOUND != 0 && cert == 0 {
        return None;
    }
    Some(CredentialInput { cert, root, policy })
}

/// The ALPN names of a `SECBUFFER_APPLICATION_PROTOCOLS` buffer holding one
/// `SEC_APPLICATION_PROTOCOL_LIST`.
fn application_protocols(bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let total = le32(bytes.get(..4)?, 0) as usize;
    let list = bytes.get(4..4usize.checked_add(total)?)?;
    // SecApplicationProtocolNegotiationExt_ALPN.
    if le32(list.get(..4)?, 0) != 2 {
        return None;
    }
    let size = usize::from(u16::from_le_bytes(list.get(4..6)?.try_into().ok()?));
    let mut names = list.get(6..)?;
    if size == 0 || names.len() != size {
        return None;
    }
    let mut out = Vec::new();
    while let Some((&length, rest)) = names.split_first() {
        if length == 0 || out.len() >= 32 {
            return None;
        }
        let (name, rest) = rest.split_at_checked(usize::from(length))?;
        out.push(name.to_vec());
        names = rest;
    }
    Some(out)
}

fn acquire(
    ctx: &mut ServiceContext<'_>,
    package: u64,
    usage: u32,
    auth_data: u64,
    get_key_fn: u64,
    output: u64,
    expiry: u64,
    wide: bool,
) -> Outcome {
    let Some(name) = string(ctx.memory, package, wide) else {
        return Ok(PACKAGE_NOT_FOUND);
    };
    if ![
        "Schannel",
        "Microsoft Unified Security Protocol Provider",
        "Microsoft SSL Protocol Provider",
    ]
    .iter()
    .any(|name2| name.eq_ignore_ascii_case(name2))
    {
        return Ok(PACKAGE_NOT_FOUND);
    }
    if !matches!(usage, 1..=3) || get_key_fn != 0 {
        return Ok(UNSUPPORTED);
    }
    if !can_write(ctx.memory, output, 16)
        || !optional_write(ctx.memory, expiry, 8)
        || !nonoverlapping((output, 16), optional_span(expiry, 8))
    {
        return Ok(INVALID_TOKEN);
    }
    let Some(input) = parse_credentials(ctx.memory, auth_data, usage) else {
        return Ok(if usage & INBOUND != 0 && auth_data == 0 {
            NO_CREDENTIALS
        } else {
            INVALID_TOKEN
        });
    };
    let roots = match crypt32::trusted_roots(ctx.state, input.root) {
        Ok(roots) if roots.len() <= 64 => roots,
        Ok(_) => return Ok(INSUFFICIENT_MEMORY),
        Err(e) => return Ok(status(e)),
    };
    let material = if input.cert != 0 {
        match crypt32::credential_material(ctx.state, input.cert) {
            Ok(material) => Some(material),
            Err(e) => return Ok(status(e)),
        }
    } else {
        None
    };
    let expires = material
        .as_ref()
        .and_then(|(certs, _)| certs.first())
        .map(|cert| cert.not_after)
        .and_then(|seconds| seconds.checked_add(11_644_473_600))
        .and_then(|seconds| u64::try_from(seconds).ok())
        .and_then(|seconds| seconds.checked_mul(10_000_000))
        .unwrap_or(i64::MAX as u64);
    let mut ticket_key = [0; 32];
    if crypt32::fill_random(&mut ticket_key).is_err() {
        return Ok(INTERNAL_ERROR);
    }
    let mut state = ctx.state.secur32.lock().expect("SSPI state");
    if state.credentials.len() >= MAX_HANDLES {
        return Ok(INSUFFICIENT_MEMORY);
    }
    let Some(id) = state.next_handle() else {
        return Ok(INSUFFICIENT_MEMORY);
    };
    write_handle(ctx.memory, output, id, CRED_COOKIE)?;
    write_u64(ctx.memory, expiry, expires)?;
    state.credentials.insert(
        id,
        Credentials {
            usage,
            roots,
            material,
            policy: input.policy,
            ticket_key,
        },
    );
    Ok(OK)
}

pub(crate) fn acquire_credentials_handle_a(
    ctx: &mut ServiceContext<'_>,
    _principal: u64,
    package: u64,
    usage: u32,
    _logon_id: u64,
    auth_data: u64,
    get_key_fn: u64,
    _get_key_arg: u64,
    output: u64,
    expiry: u64,
) -> Outcome {
    acquire(
        ctx, package, usage, auth_data, get_key_fn, output, expiry, false,
    )
}
pub(crate) fn acquire_credentials_handle_w(
    ctx: &mut ServiceContext<'_>,
    _principal: u64,
    package: u64,
    usage: u32,
    _logon_id: u64,
    auth_data: u64,
    get_key_fn: u64,
    _get_key_arg: u64,
    output: u64,
    expiry: u64,
) -> Outcome {
    acquire(
        ctx, package, usage, auth_data, get_key_fn, output, expiry, true,
    )
}

#[derive(Clone, Copy)]
struct Buffer {
    at: u64,
    len: usize,
    kind: u32,
    ptr: u64,
}
impl Buffer {
    fn store(
        self,
        memory: &mut GuestMemory,
        len: usize,
        kind: u32,
        ptr: u64,
    ) -> Result<(), ExitReason> {
        let mut data = [0; 16];
        data[..4].copy_from_slice(&(len as u32).to_le_bytes());
        data[4..8].copy_from_slice(&kind.to_le_bytes());
        data[8..].copy_from_slice(&ptr.to_le_bytes());
        write(memory, self.at, &data)
    }
    fn bytes(self, memory: &GuestMemory) -> Option<Vec<u8>> {
        if self.len > MAX_TOKEN || self.len != 0 && self.ptr == 0 {
            return None;
        }
        let mut data = vec![0; self.len];
        if !data.is_empty() {
            memory.read_bytes(self.ptr, &mut data).ok()?;
        }
        Some(data)
    }
}
fn buffers(memory: &GuestMemory, descriptor: u64) -> Option<Vec<Buffer>> {
    let desc = read::<16>(memory, descriptor)?;
    let count = le32(&desc, 4) as usize;
    if le32(&desc, 0) != 0 || count == 0 || count > MAX_BUFFERS {
        return None;
    }
    let start = le64(&desc, 8);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let at = start.checked_add((i * 16) as u64)?;
        if !can_write(memory, at, 16) {
            return None;
        }
        let data = read::<16>(memory, at)?;
        let kind = le32(&data, 4);
        if kind & 0xf0000000 != 0 {
            return None;
        }
        out.push(Buffer {
            at,
            len: le32(&data, 0) as usize,
            kind,
            ptr: le64(&data, 8),
        });
    }
    Some(out)
}
fn find(bufs: &[Buffer], kind: u32) -> Option<Buffer> {
    let mut matches = bufs.iter().copied().filter(|b| b.kind == kind);
    let first = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    Some(first)
}
fn spare(bufs: &[Buffer]) -> Option<Buffer> {
    bufs.iter()
        .copied()
        .find(|b| matches!(b.kind, EMPTY | MISSING))
}
fn missing(memory: &mut GuestMemory, bufs: &[Buffer], data: &[u8]) -> Result<(), ExitReason> {
    let amount = if data.len() < 5 {
        5 - data.len()
    } else {
        let record_size = 5 + usize::from(u16::from_be_bytes([data[3], data[4]]));
        record_size.saturating_sub(data.len()).max(1)
    };
    if let Some(buffer) = spare(bufs) {
        buffer.store(memory, amount, MISSING, 0)?;
    }
    Ok(())
}

fn random_bytes() -> Result<[u8; 32], u32> {
    let mut bytes = [0; 32];
    crypt32::fill_random(&mut bytes).map_err(|_| INTERNAL_ERROR)?;
    Ok(bytes)
}

/// What one `InitializeSecurityContext` or `AcceptSecurityContext` call asks of
/// a new context.
struct NewContext {
    server: bool,
    wide: bool,
    target: u64,
    mutual: bool,
    alpn: Vec<Vec<u8>>,
}

fn new_connection(
    ctx: &ServiceContext<'_>,
    credentials: &Credentials,
    sessions: &BTreeMap<(u64, String), CachedSession>,
    credential: u64,
    request: NewContext,
) -> Result<(ContextEntry, Vec<u8>), u32> {
    let server = request.server;
    let role = if server { INBOUND } else { OUTBOUND };
    if credentials.usage & role == 0 {
        return Err(NO_CREDENTIALS);
    }
    let versions = credentials.policy.versions(server);
    let random = random_bytes()?;
    let x25519 = random_bytes()?;
    let mut ephemeral = [0; 32];
    // TLS library rejects out-of-domain ephemeral scalars; generate until valid.
    for _ in 0..8 {
        ephemeral = random_bytes()?;
        if xenora_tls::pk::p256_public(&ephemeral).is_ok() {
            break;
        }
    }
    let identity = credentials
        .material
        .clone()
        .map(|(certificates, key)| Identity { certificates, key });
    let now = crypt32::session_unix_time(ctx.state).map_err(status)?;
    let session_id = random_bytes()?;
    let mut cache_name = None;
    let mut offered = None;
    let (tls, initial) = if server {
        let mut config = ServerConfig::new(
            identity.ok_or(NO_CREDENTIALS)?,
            now,
            random,
            x25519,
            ephemeral,
        );
        config.suites.clone_from(&credentials.policy.suites);
        config.alpn = request.alpn;
        config.client_auth = request.mutual.then(|| ClientAuth {
            roots: credentials.roots.clone(),
            required: true,
        });
        config.ticket_key = credentials
            .policy
            .reconnect
            .then_some(credentials.ticket_key);
        let tls = Connection::server(versions, config).map_err(status)?;
        (tls, Vec::new())
    } else {
        let server_name =
            string(ctx.memory, request.target, request.wide).ok_or(WRONG_PRINCIPAL)?;
        if server_name.is_empty() {
            return Err(WRONG_PRINCIPAL);
        }
        let mut config = ClientConfig::new(
            server_name.clone(),
            credentials.roots.clone(),
            now,
            random,
            x25519,
            ephemeral,
        );
        config.suites.clone_from(&credentials.policy.suites);
        config.alpn = request.alpn;
        config.identity = identity;
        if credentials.policy.reconnect {
            let name = server_name.to_ascii_lowercase();
            if let Some(cached) = sessions.get(&(credential, name.clone())) {
                config.session = Some(cached.session.clone());
                offered = Some(cached.id);
            }
            cache_name = Some(name);
        }
        Connection::client(versions, config).map_err(|error| {
            if error == Error::InvalidInput {
                WRONG_PRINCIPAL
            } else {
                status(error)
            }
        })?
    };
    Ok((
        ContextEntry {
            server,
            credential,
            tls,
            shutdown: false,
            shutdown_sent: false,
            key_update: false,
            post_handshake: false,
            cache_name,
            offered,
            session_id,
        },
        initial,
    ))
}

fn handshake(
    ctx: &mut ServiceContext<'_>,
    server: bool,
    wide: bool,
    cred_ptr: u64,
    old_ptr: u64,
    target: u64,
    requirements: u32,
    input: u64,
    new_ptr: u64,
    output: u64,
    attributes: u64,
    expiry: u64,
) -> Outcome {
    // The local protocol has no manual-validation mode (ISC_REQ_MANUAL_CRED_VALIDATION).
    if !server && requirements & 0x0008_0000 != 0 {
        return Ok(UNSUPPORTED);
    }
    if !can_write(ctx.memory, new_ptr, 16)
        || !optional_write(ctx.memory, attributes, 4)
        || !optional_write(ctx.memory, expiry, 8)
    {
        return Ok(INVALID_TOKEN);
    }
    let Some(output_buffers) = buffers(ctx.memory, output) else {
        return Ok(INVALID_TOKEN);
    };
    let Some(token) = find(&output_buffers, TOKEN) else {
        return Ok(INVALID_TOKEN);
    };
    // Even on policy rejection, the output token descriptor must not
    // overwrite a credential, context handle or an output parameter.
    if [
        (new_ptr, 16),
        (output, 16),
        optional_span(old_ptr, 16),
        optional_span(cred_ptr, 16),
        optional_span(attributes, 4),
        optional_span(expiry, 8),
    ]
    .iter()
    .any(|&span| !nonoverlapping(span, (token.at, 16)))
    {
        return Ok(INVALID_TOKEN);
    }
    let input_buffers = if input == 0 {
        Vec::new()
    } else {
        let Some(bufs) = buffers(ctx.memory, input) else {
            return Ok(INVALID_TOKEN);
        };
        bufs
    };
    let alpn = match input_buffers
        .iter()
        .find(|buffer| buffer.kind == APPLICATION_PROTOCOLS)
    {
        Some(buffer) => {
            let Some(names) = buffer
                .bytes(ctx.memory)
                .and_then(|bytes| application_protocols(&bytes))
            else {
                return Ok(INVALID_TOKEN);
            };
            names
        }
        None => Vec::new(),
    };
    let mut input_tokens = input_buffers
        .iter()
        .copied()
        .filter(|b| matches!(b.kind, TOKEN | DATA));
    let input_token = input_tokens.next();
    if input_tokens.next().is_some() {
        return Ok(INVALID_TOKEN);
    }
    let input_bytes = if let Some(token) = input_token {
        if let Some(spare) = spare(&input_buffers)
            && [
                (token.ptr, token.len),
                optional_span(old_ptr, 16),
                optional_span(cred_ptr, 16),
                (new_ptr, 16),
                (input, 16),
            ]
            .iter()
            .any(|&span| !nonoverlapping(span, (spare.at, 16)))
        {
            return Ok(INVALID_TOKEN);
        }
        let Some(bytes) = token.bytes(ctx.memory) else {
            return Ok(INVALID_TOKEN);
        };
        bytes
    } else {
        Vec::new()
    };
    let mut state = ctx.state.secur32.lock().expect("SSPI state");
    let existing = if old_ptr == 0 {
        None
    } else {
        let Some(id) = read_handle(ctx.memory, old_ptr, CTX_COOKIE) else {
            return Ok(INVALID_HANDLE);
        };
        let Some(entry) = state.contexts.get(&id) else {
            return Ok(INVALID_HANDLE);
        };
        if entry.server != server {
            return Ok(INVALID_HANDLE);
        }
        Some((id, entry.clone()))
    };
    let (mut entry, mut result, prior_id) = if let Some((id, entry)) = existing {
        if cred_ptr != 0 && read_handle(ctx.memory, cred_ptr, CRED_COOKIE) != Some(entry.credential)
        {
            return Ok(INVALID_HANDLE);
        }
        (entry, Vec::new(), Some(id))
    } else {
        if state.contexts.len() >= MAX_HANDLES {
            return Ok(INSUFFICIENT_MEMORY);
        }
        let Some(credential) = read_handle(ctx.memory, cred_ptr, CRED_COOKIE) else {
            return Ok(INVALID_HANDLE);
        };
        let Some(creds) = state.credentials.get(&credential) else {
            return Ok(INVALID_HANDLE);
        };
        let request = NewContext {
            server,
            wide,
            target,
            mutual: server && requirements & MUTUAL_AUTH != 0,
            alpn,
        };
        let (entry, initial) =
            match new_connection(ctx, creds, &state.sessions, credential, request) {
                Ok(pair) => pair,
                Err(code) => return Ok(code),
            };
        (entry, initial, None)
    };
    let (consumed, complete) = if entry.shutdown {
        if !input_bytes.is_empty() {
            return Ok(INVALID_TOKEN);
        }
        result = match entry.tls.close() {
            Ok(result) => result,
            Err(e) => return Ok(status(e)),
        };
        entry.shutdown = false;
        entry.shutdown_sent = true;
        (0, true)
    } else if entry.key_update {
        if !input_bytes.is_empty() {
            return Ok(INVALID_TOKEN);
        }
        // The peer is asked to update its own keys as well.
        result = match entry.tls.update_keys(true) {
            Ok(result) => result,
            Err(e) => return Ok(status(e)),
        };
        entry.key_update = false;
        (0, true)
    } else if server || prior_id.is_some() {
        if entry.tls.is_complete() && !entry.post_handshake {
            return Ok(INVALID_TOKEN);
        }
        match entry.tls.handshake(&input_bytes) {
            Ok(handshake) => {
                // Cryptographic chain validation is only one part of the
                // guest session policy. Check every verified path member
                // before exposing any client flight or completion.
                if crypt32::is_distrusted(ctx.state, entry.tls.verified_peer_chain()) {
                    entry.tls.reject_verified_peer();
                    if let Some(id) = prior_id {
                        state.contexts.insert(id, entry);
                    }
                    let ptr = if requirements & ALLOCATE_MEMORY != 0 {
                        0
                    } else {
                        token.ptr
                    };
                    token.store(ctx.memory, 0, TOKEN, ptr)?;
                    return Ok(CERT_UNKNOWN);
                }
                result = handshake.output;
                entry.post_handshake = false;
                (handshake.consumed, handshake.complete)
            }
            Err(Error::IncompleteMessage) => {
                missing(ctx.memory, &input_buffers, &input_bytes)?;
                return Ok(INCOMPLETE_MESSAGE);
            }
            Err(e) => {
                if let Some(id) = prior_id {
                    state.contexts.insert(id, entry);
                }
                return Ok(status(e));
            }
        }
    } else {
        if !input_bytes.is_empty() {
            return Ok(INVALID_TOKEN);
        }
        (0, false)
    };
    let remaining = input_bytes.len() - consumed;
    let extra = if remaining > 0 {
        let Some(spare) = spare(&input_buffers) else {
            return Ok(BUFFER_TOO_SMALL);
        };
        let Some(ptr) = input_token.and_then(|token| token.ptr.checked_add(consumed as u64)) else {
            return Ok(INVALID_TOKEN);
        };
        Some((spare, remaining, EXTRA, ptr))
    } else {
        spare(&input_buffers)
            .filter(|buffer| buffer.kind == MISSING)
            .map(|buffer| (buffer, 0, EMPTY, 0))
    };
    let allocate = requirements & ALLOCATE_MEMORY != 0;
    if !allocate && result.len() > token.len {
        return Ok(BUFFER_TOO_SMALL);
    }
    let mut spans = vec![
        (new_ptr, 16),
        optional_span(attributes, 4),
        optional_span(expiry, 8),
        (token.at, 16),
        (output, 16),
        optional_span(cred_ptr, 16),
    ];
    if input != output {
        spans.push(optional_span(input, 16));
    }
    if old_ptr != new_ptr {
        spans.push(optional_span(old_ptr, 16));
    }
    if let Some((extra_buffer, extra_len, _, extra_ptr)) = extra {
        spans.push((extra_buffer.at, 16));
        spans.push((extra_ptr, extra_len));
    }
    if !allocate {
        spans.push((token.ptr, result.len()));
    }
    if !disjoint(&spans) {
        return Ok(INVALID_TOKEN);
    }
    let output_ptr = if result.is_empty() {
        if allocate { 0 } else { token.ptr }
    } else if allocate {
        if state.allocations.len() >= MAX_ALLOCATIONS {
            return Ok(INSUFFICIENT_MEMORY);
        }
        match ctx.memory.map_heap_allocation(PROCESS_HEAP, result.len()) {
            Ok(ptr) => ptr,
            Err(_) => return Ok(INSUFFICIENT_MEMORY),
        }
    } else {
        if !can_write(ctx.memory, token.ptr, result.len()) {
            return Ok(INVALID_TOKEN);
        }
        token.ptr
    };
    let id = match prior_id {
        Some(id) => id,
        None => match state.next_handle() {
            Some(id) => id,
            None => {
                if allocate && output_ptr != 0 {
                    ctx.memory.release_heap_allocation(PROCESS_HEAP, output_ptr);
                }
                return Ok(INSUFFICIENT_MEMORY);
            }
        },
    };
    if !result.is_empty() {
        write(ctx.memory, output_ptr, &result)?;
    }
    token.store(ctx.memory, result.len(), TOKEN, output_ptr)?;
    if let Some((buffer, len, kind, ptr)) = extra {
        buffer.store(ctx.memory, len, kind, ptr)?;
    }
    write_handle(ctx.memory, new_ptr, id, CTX_COOKIE)?;
    let stream_and_integrity = if server { 0x30000 } else { 0x18000 };
    write_u32(
        ctx.memory,
        attributes,
        stream_and_integrity
            | 0x10
            | 4
            | 8
            | (requirements & MUTUAL_AUTH)
            | if allocate { ALLOCATE_MEMORY } else { 0 },
    )?;
    write_u64(ctx.memory, expiry, i64::MAX as u64)?;
    if allocate && output_ptr != 0 {
        state.allocations.insert(output_ptr);
    }
    // A ticket is offered once. A resumed connection keeps its session id.
    if prior_id.is_none()
        && entry.offered.is_some()
        && let Some(name) = &entry.cache_name
    {
        state.sessions.remove(&(entry.credential, name.clone()));
    }
    if complete
        && entry.tls.resumed()
        && let Some(offered) = entry.offered
    {
        entry.session_id = offered;
    }
    state.remember(&mut entry);
    state.contexts.insert(id, entry);
    Ok(if complete { OK } else { CONTINUE })
}
pub(crate) fn initialize_security_context_a(
    ctx: &mut ServiceContext<'_>,
    credentials: u64,
    old_context: u64,
    target: u64,
    requirements: u32,
    _reserved1: u32,
    _target_rep: u32,
    input: u64,
    _reserved2: u32,
    new_context: u64,
    output: u64,
    attributes: u64,
    expiry: u64,
) -> Outcome {
    handshake(
        ctx,
        false,
        false,
        credentials,
        old_context,
        target,
        requirements,
        input,
        new_context,
        output,
        attributes,
        expiry,
    )
}
pub(crate) fn initialize_security_context_w(
    ctx: &mut ServiceContext<'_>,
    credentials: u64,
    old_context: u64,
    target: u64,
    requirements: u32,
    _reserved1: u32,
    _target_rep: u32,
    input: u64,
    _reserved2: u32,
    new_context: u64,
    output: u64,
    attributes: u64,
    expiry: u64,
) -> Outcome {
    handshake(
        ctx,
        false,
        true,
        credentials,
        old_context,
        target,
        requirements,
        input,
        new_context,
        output,
        attributes,
        expiry,
    )
}
pub(crate) fn accept_security_context(
    ctx: &mut ServiceContext<'_>,
    credentials: u64,
    old_context: u64,
    input: u64,
    requirements: u32,
    _target_rep: u32,
    new_context: u64,
    output: u64,
    attributes: u64,
    expiry: u64,
) -> Outcome {
    handshake(
        ctx,
        true,
        false,
        credentials,
        old_context,
        0,
        requirements,
        input,
        new_context,
        output,
        attributes,
        expiry,
    )
}
/// `SecPkgContext_ConnectionInfo`. ChaCha20-Poly1305 has no `ALG_ID`.
fn connection_info(entry: &ContextEntry) -> [u32; 7] {
    let modern = entry.tls.version() == Some(TLS13);
    let protocol = match (modern, entry.server) {
        (true, true) => PROTOCOL_TLS13_SERVER,
        (true, false) => PROTOCOL_TLS13_CLIENT,
        (false, true) => PROTOCOL_TLS12_SERVER,
        (false, false) => PROTOCOL_TLS12_CLIENT,
    };
    // CALG_AES_128, CALG_AES_256, CALG_SHA_256, CALG_SHA_384.
    let (cipher, strength, hash, hash_strength) = match entry.tls.cipher_suite() {
        Some(tls13::TLS_AES_256_GCM_SHA384) => (0x6610, 256, 0x800d, 384),
        Some(tls13::TLS_CHACHA20_POLY1305_SHA256) => (0, 256, 0x800c, 256),
        _ => (0x660e, 128, 0x800c, 256),
    };
    let exchange_strength = if entry.tls.group() == Some(GROUP_X25519) {
        255
    } else {
        256
    };
    // CALG_ECDH_EPHEM.
    [
        protocol,
        cipher,
        strength,
        hash,
        hash_strength,
        0xae06,
        exchange_strength,
    ]
}

/// `SecPkgInfoA/W` followed by its strings, in one `FreeContextBuffer` block.
fn package_info(ctx: &mut ServiceContext<'_>, wide: bool) -> Result<Option<u64>, ExitReason> {
    let encode = |text: &str| -> Vec<u8> {
        if wide {
            text.encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect()
        } else {
            text.bytes().chain([0]).collect()
        }
    };
    let name = encode("Microsoft Unified Security Protocol Provider");
    let comment = encode("Xenora local Schannel");
    let size = 32 + name.len() + comment.len();
    let mut state = ctx.state.secur32.lock().expect("SSPI state");
    if state.allocations.len() >= MAX_ALLOCATIONS {
        return Ok(None);
    }
    let Ok(base) = ctx.memory.map_heap_allocation(PROCESS_HEAP, size) else {
        return Ok(None);
    };
    let mut block = vec![0; 32];
    // Integrity, privacy, connection, multi-leg, extended error, Win32 names,
    // stream and mutual authentication.
    block[..4].copy_from_slice(&0x0001_06b3u32.to_le_bytes());
    block[4..6].copy_from_slice(&1u16.to_le_bytes());
    // UNISP_RPC_ID.
    block[6..8].copy_from_slice(&14u16.to_le_bytes());
    block[8..12].copy_from_slice(&0x6000u32.to_le_bytes());
    block[16..24].copy_from_slice(&(base + 32).to_le_bytes());
    block[24..32].copy_from_slice(&(base + 32 + name.len() as u64).to_le_bytes());
    block.extend(name);
    block.extend(comment);
    write(ctx.memory, base, &block)?;
    state.allocations.insert(base);
    Ok(Some(base))
}

fn query(
    ctx: &mut ServiceContext<'_>,
    handle: u64,
    attribute: u32,
    output: u64,
    wide: bool,
) -> Outcome {
    let Some(id) = read_handle(ctx.memory, handle, CTX_COOKIE) else {
        return Ok(INVALID_HANDLE);
    };
    let state = ctx.state.secur32.lock().expect("SSPI state");
    let Some(entry) = state.contexts.get(&id) else {
        return Ok(INVALID_HANDLE);
    };
    if !entry.tls.is_complete() {
        return Ok(INVALID_HANDLE);
    }
    let size = match attribute {
        // SECPKG_ATTR_STREAM_SIZES.
        4 => 20,
        // SECPKG_ATTR_NEGOTIATION_INFO.
        12 => 16,
        // SECPKG_ATTR_APPLICATION_PROTOCOL.
        35 => 264,
        // SECPKG_ATTR_REMOTE_CERT_CONTEXT.
        0x53 => 8,
        // SECPKG_ATTR_CONNECTION_INFO.
        0x5a => 28,
        // SECPKG_ATTR_SESSION_INFO.
        0x5d => 40,
        _ => return Ok(UNSUPPORTED),
    };
    if !can_write(ctx.memory, output, size) {
        return Ok(INVALID_TOKEN);
    }
    let mut bytes = Vec::with_capacity(size);
    match attribute {
        4 => {
            let values = [
                entry.tls.header_len() as u32,
                entry.tls.trailer_len() as u32,
                MAX_PLAINTEXT as u32,
                4,
                1,
            ];
            bytes.extend(values.into_iter().flat_map(u32::to_le_bytes));
        }
        12 => {
            drop(state);
            let Some(info) = package_info(ctx, wide)? else {
                return Ok(INSUFFICIENT_MEMORY);
            };
            bytes.extend(info.to_le_bytes());
            // SECPKG_NEGOTIATION_COMPLETE and padding.
            bytes.resize(size, 0);
        }
        35 => {
            bytes.resize(size, 0);
            if let Some(name) = entry.tls.alpn() {
                // Success, ALPN, then the selected identifier.
                bytes[..4].copy_from_slice(&1u32.to_le_bytes());
                bytes[4..8].copy_from_slice(&2u32.to_le_bytes());
                bytes[8] = name.len() as u8;
                bytes[9..9 + name.len()].copy_from_slice(name);
            }
        }
        0x53 => {
            let Some(cert) = entry.tls.peer_certificate().cloned() else {
                return Ok(NO_CREDENTIALS);
            };
            drop(state);
            let cert_ptr = crypt32::standalone_context(ctx.state, ctx.memory, &cert)?;
            if cert_ptr == 0 {
                return Ok(INSUFFICIENT_MEMORY);
            }
            bytes.extend(cert_ptr.to_le_bytes());
        }
        0x5a => bytes.extend(
            connection_info(entry)
                .into_iter()
                .flat_map(u32::to_le_bytes),
        ),
        _ => {
            // SSL_SESSION_RECONNECT.
            bytes.extend(u32::from(entry.tls.resumed()).to_le_bytes());
            bytes.extend(32u32.to_le_bytes());
            bytes.extend(entry.session_id);
        }
    }
    write(ctx.memory, output, &bytes)?;
    Ok(OK)
}
pub(crate) fn query_context_attributes_a(
    ctx: &mut ServiceContext<'_>,
    handle: u64,
    attribute: u32,
    output: u64,
) -> Outcome {
    query(ctx, handle, attribute, output, false)
}
pub(crate) fn query_context_attributes_w(
    ctx: &mut ServiceContext<'_>,
    handle: u64,
    attribute: u32,
    output: u64,
) -> Outcome {
    query(ctx, handle, attribute, output, true)
}

fn optional_span(address: u64, size: usize) -> (u64, usize) {
    (address, if address == 0 { 0 } else { size })
}
fn disjoint(spans: &[(u64, usize)]) -> bool {
    spans
        .iter()
        .enumerate()
        .all(|(i, &span)| spans[..i].iter().all(|&other| nonoverlapping(span, other)))
}
fn nonoverlapping(a: (u64, usize), b: (u64, usize)) -> bool {
    a.1 == 0
        || b.1 == 0
        || a.0.checked_add(a.1 as u64).is_some_and(|end| end <= b.0)
        || b.0.checked_add(b.1 as u64).is_some_and(|end| end <= a.0)
}
pub(crate) fn encrypt_message(
    ctx: &mut ServiceContext<'_>,
    handle: u64,
    qop: u32,
    message: u64,
    _sequence: u32,
) -> Outcome {
    if qop != 0 {
        return Ok(UNSUPPORTED);
    }
    let Some(id) = read_handle(ctx.memory, handle, CTX_COOKIE) else {
        return Ok(INVALID_HANDLE);
    };
    let Some(bufs) = buffers(ctx.memory, message) else {
        return Ok(INVALID_TOKEN);
    };
    let (Some(header), Some(data), Some(trailer)) = (
        find(&bufs, STREAM_HEADER),
        find(&bufs, DATA),
        find(&bufs, STREAM_TRAILER),
    ) else {
        return Ok(INVALID_TOKEN);
    };
    let (h, t) = {
        let state = ctx.state.secur32.lock().expect("SSPI state");
        let Some(entry) = state.contexts.get(&id) else {
            return Ok(INVALID_HANDLE);
        };
        (entry.tls.header_len(), entry.tls.trailer_len())
    };
    if header.len < h || trailer.len < t || data.len > MAX_PLAINTEXT {
        return Ok(BUFFER_TOO_SMALL);
    }
    let spans = [(header.ptr, h), (data.ptr, data.len), (trailer.ptr, t)];
    let mut all_spans = spans.to_vec();
    all_spans.extend([(handle, 16), (message, 16)]);
    all_spans.extend(bufs.iter().map(|buffer| (buffer.at, 16)));
    if !disjoint(&all_spans)
        || spans
            .iter()
            .any(|&(ptr, len)| len != 0 && !can_write(ctx.memory, ptr, len))
    {
        return Ok(INVALID_TOKEN);
    }
    let Some(plaintext) = data.bytes(ctx.memory) else {
        return Ok(INVALID_TOKEN);
    };
    let mut state = ctx.state.secur32.lock().expect("SSPI state");
    let Some(entry) = state.contexts.get_mut(&id) else {
        return Ok(INVALID_HANDLE);
    };
    if entry.shutdown || entry.shutdown_sent || entry.post_handshake {
        return Ok(CONTEXT_EXPIRED_ERROR);
    }
    let mut tls = entry.tls.clone();
    let ciphertext = match tls.encrypt(&plaintext) {
        Ok(bytes) => bytes,
        Err(e) => return Ok(status(e)),
    };
    write(ctx.memory, header.ptr, &ciphertext[..h])?;
    if data.len != 0 {
        write(ctx.memory, data.ptr, &ciphertext[h..h + data.len])?;
    }
    write(ctx.memory, trailer.ptr, &ciphertext[h + data.len..])?;
    header.store(ctx.memory, h, STREAM_HEADER, header.ptr)?;
    data.store(ctx.memory, data.len, DATA, data.ptr)?;
    trailer.store(ctx.memory, t, STREAM_TRAILER, trailer.ptr)?;
    entry.tls = tls;
    Ok(OK)
}

pub(crate) fn decrypt_message(
    ctx: &mut ServiceContext<'_>,
    handle: u64,
    message: u64,
    _sequence: u32,
    qop: u64,
) -> Outcome {
    let Some(id) = read_handle(ctx.memory, handle, CTX_COOKIE) else {
        return Ok(INVALID_HANDLE);
    };
    let Some(bufs) = buffers(ctx.memory, message) else {
        return Ok(INVALID_TOKEN);
    };
    let Some(data) = find(&bufs, DATA) else {
        return Ok(INVALID_TOKEN);
    };
    let empties: Vec<_> = bufs
        .iter()
        .copied()
        .filter(|buffer| matches!(buffer.kind, EMPTY | MISSING))
        .collect();
    let mut spans = vec![
        (handle, 16),
        (message, 16),
        (data.ptr, data.len),
        optional_span(qop, 4),
    ];
    spans.extend(bufs.iter().map(|buffer| (buffer.at, 16)));
    if empties.len() < 3 || !optional_write(ctx.memory, qop, 4) || !disjoint(&spans) {
        return Ok(INVALID_TOKEN);
    }
    let Some(bytes) = data.bytes(ctx.memory) else {
        return Ok(INVALID_TOKEN);
    };
    if data.len > 0 && !can_write(ctx.memory, data.ptr, data.len) {
        return Ok(INVALID_TOKEN);
    }
    let mut state = ctx.state.secur32.lock().expect("SSPI state");
    let Some(entry) = state.contexts.get_mut(&id) else {
        return Ok(INVALID_HANDLE);
    };
    if entry.post_handshake {
        return Ok(CONTEXT_EXPIRED_ERROR);
    }
    let mut tls = entry.tls.clone();
    let record = match tls.decrypt(&bytes) {
        Ok(record) => record,
        Err(Error::IncompleteMessage) => {
            missing(ctx.memory, &bufs, &bytes)?;
            return Ok(INCOMPLETE_MESSAGE);
        }
        Err(Error::Closed) => return Ok(CONTEXT_EXPIRED_ERROR),
        Err(_) => {
            entry.tls = tls;
            return Ok(DECRYPT_FAILURE);
        }
    };
    let base = data.ptr;
    if record.post_handshake {
        // The record is left untouched and unconsumed: the handshake function
        // receives this same buffer as a token and processes it.
        data.store(ctx.memory, bytes.len(), TOKEN, base)?;
        empties[0].store(ctx.memory, 0, EMPTY, 0)?;
        empties[1].store(ctx.memory, 0, EMPTY, 0)?;
        empties[2].store(ctx.memory, bytes.len(), EXTRA, base)?;
        write_u32(ctx.memory, qop, 0)?;
        entry.post_handshake = true;
        return Ok(RENEGOTIATE);
    }
    let h = tls.header_len();
    let t = record.consumed - h - record.plaintext.len();
    if !record.plaintext.is_empty() {
        write(ctx.memory, base + h as u64, &record.plaintext)?;
    }
    data.store(ctx.memory, h, STREAM_HEADER, base)?;
    empties[0].store(ctx.memory, record.plaintext.len(), DATA, base + h as u64)?;
    empties[1].store(
        ctx.memory,
        t,
        STREAM_TRAILER,
        base + (record.consumed - t) as u64,
    )?;
    if record.consumed < bytes.len() {
        empties[2].store(
            ctx.memory,
            bytes.len() - record.consumed,
            EXTRA,
            base + record.consumed as u64,
        )?;
    } else {
        empties[2].store(ctx.memory, 0, EMPTY, 0)?;
    }
    write_u32(ctx.memory, qop, 0)?;
    entry.tls = tls;
    Ok(if record.closed { CONTEXT_EXPIRED } else { OK })
}
pub(crate) fn apply_control_token(
    ctx: &mut ServiceContext<'_>,
    handle: u64,
    input: u64,
) -> Outcome {
    let Some(id) = read_handle(ctx.memory, handle, CTX_COOKIE) else {
        return Ok(INVALID_HANDLE);
    };
    let Some(bufs) = buffers(ctx.memory, input) else {
        return Ok(INVALID_TOKEN);
    };
    let Some(token) = find(&bufs, TOKEN) else {
        return Ok(INVALID_TOKEN);
    };
    // SCHANNEL_RENEGOTIATE (0) or SCHANNEL_SHUTDOWN (1).
    let control = match token.bytes(ctx.memory).as_deref() {
        Some(&[control @ 0..=1, 0, 0, 0]) => control,
        _ => return Ok(INVALID_TOKEN),
    };
    let mut state = ctx.state.secur32.lock().expect("SSPI state");
    let Some(entry) = state.contexts.get_mut(&id) else {
        return Ok(INVALID_HANDLE);
    };
    if !entry.tls.is_complete() || entry.shutdown || entry.shutdown_sent {
        return Ok(INVALID_HANDLE);
    }
    if control == 1 {
        entry.shutdown = true;
    } else if entry.tls.version() == Some(TLS13) && !entry.post_handshake {
        entry.key_update = true;
    } else {
        // TLS 1.2 renegotiation is not implemented.
        return Ok(UNSUPPORTED);
    }
    Ok(OK)
}
pub(crate) fn delete_security_context(ctx: &mut ServiceContext<'_>, handle: u64) -> Outcome {
    let Some(id) = read_handle(ctx.memory, handle, CTX_COOKIE) else {
        return Ok(INVALID_HANDLE);
    };
    let mut state = ctx.state.secur32.lock().expect("SSPI state");
    Ok(if state.contexts.remove(&id).is_some() {
        OK
    } else {
        INVALID_HANDLE
    })
}
pub(crate) fn free_credentials_handle(ctx: &mut ServiceContext<'_>, handle: u64) -> Outcome {
    let Some(id) = read_handle(ctx.memory, handle, CRED_COOKIE) else {
        return Ok(INVALID_HANDLE);
    };
    let mut state = ctx.state.secur32.lock().expect("SSPI state");
    state
        .sessions
        .retain(|(credential, _), _| *credential != id);
    Ok(if state.credentials.remove(&id).is_some() {
        OK
    } else {
        INVALID_HANDLE
    })
}
pub(crate) fn free_context_buffer(ctx: &mut ServiceContext<'_>, buffer: u64) -> Outcome {
    let mut state = ctx.state.secur32.lock().expect("SSPI state");
    if !state.allocations.remove(&buffer) {
        return Ok(INVALID_HANDLE);
    }
    Ok(
        if ctx.memory.release_heap_allocation(PROCESS_HEAP, buffer) {
            OK
        } else {
            INVALID_HANDLE
        },
    )
}
