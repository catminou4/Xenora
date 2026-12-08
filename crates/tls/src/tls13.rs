// SPDX-License-Identifier: GPL-3.0-or-later
//! TLS 1.3 (RFC 8446) as an in-memory state machine for local guest peers.
//!
//! The engine never opens a socket: callers move bytes between peers. Random
//! values and ephemeral scalars come from the caller, and the underlying
//! arithmetic is variable-time, so it must not protect production secrets.
//!
//! Implemented: 1-RTT handshakes with (EC)DHE over X25519 or P-256, the
//! `TLS_AES_128_GCM_SHA256`, `TLS_AES_256_GCM_SHA384` and
//! `TLS_CHACHA20_POLY1305_SHA256` suites, HelloRetryRequest, ALPN, client
//! certificates, ticket resumption with a fresh (EC)DHE exchange, KeyUpdate and
//! close_notify. Not implemented: 0-RTT, external PSKs, PSK-only key exchange,
//! post-handshake authentication and the record size limit extension.
mod client;
pub(crate) mod codec;
mod record;
#[cfg(test)]
mod rfc8448;
mod schedule;
mod server;
mod ticket;

use crate::pk::{self, HashAlgorithm, PublicKey, SignatureAlgorithm, SigningKey};
use crate::x509::Certificate;
use crate::{Error, Result};
use codec::Reader;
use record::{ALERT, APPLICATION, CHANGE_CIPHER_SPEC, HANDSHAKE, Protection};
use schedule::Schedule;

pub use crate::tls12::HandshakeResult;
pub use schedule::{derive_secret, hkdf_expand, hkdf_expand_label, hkdf_extract};
pub use ticket::Session;

pub(crate) use codec::DOWNGRADE_TLS12;
pub(crate) use record::split;

pub const TLS_AES_128_GCM_SHA256: u16 = 0x1301;
pub const TLS_AES_256_GCM_SHA384: u16 = 0x1302;
pub const TLS_CHACHA20_POLY1305_SHA256: u16 = 0x1303;
pub const GROUP_SECP256R1: u16 = 0x0017;
pub const GROUP_X25519: u16 = 0x001d;
/// The largest application fragment of one record.
pub const MAX_PLAINTEXT: usize = 16_384;
/// Bytes before the protected content of a record.
pub const RECORD_HEADER: usize = 5;
/// Bytes after the content of an unpadded record: the content type and tag.
pub const RECORD_TRAILER: usize = 17;
const MAX_INNER: usize = MAX_PLAINTEXT + 1;
const MAX_HANDSHAKE: usize = 512 * 1024;
const MAX_CERTIFICATES: usize = 16;

/// Handshake signature schemes, in the order this implementation offers them.
/// The last three appear in certificates only.
const SIGNATURE_SCHEMES: [u16; 9] = [
    0x0403, 0x0503, 0x0807, 0x0804, 0x0805, 0x0806, 0x0401, 0x0501, 0x0601,
];

/// The cipher suites of this engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suite {
    Aes128GcmSha256,
    Aes256GcmSha384,
    Chacha20Poly1305Sha256,
}

impl Suite {
    pub const ALL: [Self; 3] = [
        Self::Aes128GcmSha256,
        Self::Aes256GcmSha384,
        Self::Chacha20Poly1305Sha256,
    ];

    pub fn id(self) -> u16 {
        match self {
            Self::Aes128GcmSha256 => TLS_AES_128_GCM_SHA256,
            Self::Aes256GcmSha384 => TLS_AES_256_GCM_SHA384,
            Self::Chacha20Poly1305Sha256 => TLS_CHACHA20_POLY1305_SHA256,
        }
    }

    pub fn from_id(id: u16) -> Option<Self> {
        Self::ALL.into_iter().find(|suite| suite.id() == id)
    }

    pub fn hash(self) -> HashAlgorithm {
        match self {
            Self::Aes256GcmSha384 => HashAlgorithm::Sha384,
            Self::Aes128GcmSha256 | Self::Chacha20Poly1305Sha256 => HashAlgorithm::Sha256,
        }
    }

    pub(crate) fn key_len(self) -> usize {
        match self {
            Self::Aes128GcmSha256 => 16,
            Self::Aes256GcmSha384 | Self::Chacha20Poly1305Sha256 => 32,
        }
    }
}

/// A certificate chain (leaf first) and the private key of its leaf.
#[derive(Clone)]
pub struct Identity {
    pub certificates: Vec<Certificate>,
    pub key: SigningKey,
}

impl Identity {
    fn check(&self) -> Result<()> {
        if self.certificates.is_empty() || self.certificates.len() > MAX_CERTIFICATES {
            return Err(Error::InvalidCertificate);
        }
        if !pk::key_pair_matches(&self.certificates[0].public_key, &self.key) {
            return Err(Error::InvalidKey);
        }
        Ok(())
    }
}

/// Client inputs. `random` and both ephemeral scalars must be fresh.
#[derive(Clone)]
pub struct ClientConfig {
    /// Sent as SNI (unless it is an IP address) and checked in the certificate.
    pub server_name: String,
    pub roots: Vec<Certificate>,
    /// Unix seconds, for certificate validity and ticket age.
    pub now: i64,
    pub random: [u8; 32],
    pub x25519: [u8; 32],
    pub p256: [u8; 32],
    /// Preference order.
    pub suites: Vec<Suite>,
    /// Preference order; a key share is sent for the first.
    pub groups: Vec<u16>,
    pub alpn: Vec<Vec<u8>>,
    /// Answers a server's CertificateRequest.
    pub identity: Option<Identity>,
    /// A ticket from an earlier connection to the same server name.
    pub session: Option<Session>,
    /// Also offer this crate's TLS 1.2 suites in the same ClientHello. A
    /// TLS 1.2 answer is handled by [`crate::negotiate`], not by this engine.
    pub offer_tls12: bool,
}

impl ClientConfig {
    pub fn new(
        server_name: impl Into<String>,
        roots: Vec<Certificate>,
        now: i64,
        random: [u8; 32],
        x25519: [u8; 32],
        p256: [u8; 32],
    ) -> Self {
        Self {
            server_name: server_name.into(),
            roots,
            now,
            random,
            x25519,
            p256,
            suites: Suite::ALL.to_vec(),
            groups: vec![GROUP_X25519, GROUP_SECP256R1],
            alpn: Vec::new(),
            identity: None,
            session: None,
            offer_tls12: false,
        }
    }
}

/// A server's request for a client certificate.
#[derive(Clone)]
pub struct ClientAuth {
    pub roots: Vec<Certificate>,
    /// Refuse the handshake when the client sends no certificate.
    pub required: bool,
}

/// Server inputs. `random` and both ephemeral scalars must be fresh.
#[derive(Clone)]
pub struct ServerConfig {
    pub identity: Identity,
    pub now: i64,
    pub random: [u8; 32],
    pub x25519: [u8; 32],
    pub p256: [u8; 32],
    /// Preference order.
    pub suites: Vec<Suite>,
    /// Preference order.
    pub groups: Vec<u16>,
    /// Preference order. When this and the client's list are both non-empty
    /// they must share a protocol.
    pub alpn: Vec<Vec<u8>>,
    pub client_auth: Option<ClientAuth>,
    /// Enables NewSessionTicket and resumption.
    pub ticket_key: Option<[u8; 32]>,
}

impl ServerConfig {
    pub fn new(
        identity: Identity,
        now: i64,
        random: [u8; 32],
        x25519: [u8; 32],
        p256: [u8; 32],
    ) -> Self {
        Self {
            identity,
            now,
            random,
            x25519,
            p256,
            suites: Suite::ALL.to_vec(),
            groups: vec![GROUP_X25519, GROUP_SECP256R1],
            alpn: Vec::new(),
            client_auth: None,
            ticket_key: None,
        }
    }
}

/// The result of processing one protected record after the handshake.
#[derive(Debug, PartialEq, Eq)]
pub struct Decrypted {
    pub consumed: usize,
    pub plaintext: Vec<u8>,
    /// The peer sent close_notify.
    pub closed: bool,
    /// The record carried a NewSessionTicket or KeyUpdate.
    pub post_handshake: bool,
    /// Records that must be sent to the peer, such as a requested KeyUpdate.
    pub output: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    ServerHello,
    EncryptedExtensions,
    CertificateOrRequest,
    Certificate,
    CertificateVerify,
    Finished,
    ClientHello,
    ClientCertificate,
    ClientCertificateVerify,
    ClientFinished,
    Connected,
    Failed,
}

/// State shared by both roles.
#[derive(Clone)]
struct Core {
    stage: Stage,
    suite: Option<Suite>,
    group: Option<u16>,
    alpn: Option<Vec<u8>>,
    server_name: Option<String>,
    resumed: bool,
    retried: bool,
    /// Handshake messages, including the `message_hash` substitution.
    transcript: Vec<u8>,
    /// Handshake bytes not yet forming a whole message.
    pending: Vec<u8>,
    schedule: Option<Schedule>,
    client_handshake: Vec<u8>,
    server_handshake: Vec<u8>,
    resumption: Vec<u8>,
    read: Option<Protection>,
    write: Option<Protection>,
    peer_chain: Vec<Certificate>,
    /// Compatibility mode: dummy change_cipher_spec records are exchanged.
    compatibility: bool,
    sent_ccs: bool,
    peer_finished: bool,
    read_closed: bool,
    write_closed: bool,
    alert: Option<u8>,
}

#[derive(Clone)]
enum Side {
    Client(Box<client::Client>),
    Server(Box<server::Server>),
}

/// One TLS 1.3 connection. Cloning stages guest buffer transactions only;
/// never send output from both copies, which would reuse AEAD nonces.
#[derive(Clone)]
pub struct Connection {
    core: Core,
    side: Side,
}

/// The alert description (RFC 8446 section 6) that reports `error`.
fn alert_for(error: Error) -> u8 {
    match error {
        Error::InvalidState => 10,
        Error::BadDigest => 20,
        Error::Limit => 22,
        Error::Unsupported => 40,
        Error::InvalidCertificate | Error::WrongPrincipal => 42,
        Error::InvalidUsage => 43,
        Error::CertificateExpired => 45,
        Error::IllegalParameter | Error::Downgrade | Error::InvalidInput => 47,
        Error::UntrustedRoot => 48,
        Error::InvalidRecord | Error::InvalidDer => 50,
        Error::InvalidSignature => 51,
        Error::CertificateRequired => 116,
        Error::NoApplicationProtocol => 120,
        _ => 80,
    }
}

fn algorithm_of(scheme: u16) -> Option<SignatureAlgorithm> {
    use HashAlgorithm::{Sha256, Sha384, Sha512};
    Some(match scheme {
        0x0403 => SignatureAlgorithm::Ecdsa(Sha256),
        0x0503 => SignatureAlgorithm::Ecdsa(Sha384),
        0x0804 => SignatureAlgorithm::RsaPss(Sha256),
        0x0805 => SignatureAlgorithm::RsaPss(Sha384),
        0x0806 => SignatureAlgorithm::RsaPss(Sha512),
        0x0807 => SignatureAlgorithm::Ed25519,
        _ => return None,
    })
}

/// TLS 1.3 binds each ECDSA scheme to one curve.
fn scheme_fits(scheme: u16, key: &PublicKey) -> bool {
    matches!(
        (scheme, key),
        (0x0403, PublicKey::P256(_))
            | (0x0503, PublicKey::P384(_))
            | (0x0807, PublicKey::Ed25519(_))
            | (0x0804..=0x0806, PublicKey::Rsa { .. })
    )
}

/// The octets signed by CertificateVerify (RFC 8446 section 4.4.3).
fn signed_content(server: bool, hash: HashAlgorithm, transcript: &[u8]) -> Vec<u8> {
    let mut content = vec![0x20; 64];
    content.extend_from_slice(if server {
        b"TLS 1.3, server CertificateVerify"
    } else {
        b"TLS 1.3, client CertificateVerify"
    });
    content.push(0);
    content.extend(hash.digest(transcript));
    content
}

fn public_share(group: u16, x25519: &[u8; 32], p256: &[u8; 32]) -> Result<Vec<u8>> {
    match group {
        GROUP_X25519 => {
            let mut base = [0; 32];
            base[0] = 9;
            xenora_cng::curve25519::x25519(x25519, &base).map_err(|_| Error::InvalidKey)
        }
        GROUP_SECP256R1 => Ok(pk::p256_public(p256)?.to_vec()),
        _ => Err(Error::Unsupported),
    }
}

fn shared_secret(group: u16, x25519: &[u8; 32], p256: &[u8; 32], peer: &[u8]) -> Result<Vec<u8>> {
    match group {
        // An all-zero result (a low-order peer point) is refused.
        GROUP_X25519 => {
            xenora_cng::curve25519::x25519(x25519, peer).map_err(|_| Error::IllegalParameter)
        }
        GROUP_SECP256R1 => pk::p256_shared(p256, peer)
            .map(|secret| secret.to_vec())
            .map_err(|_| Error::IllegalParameter),
        _ => Err(Error::Unsupported),
    }
}

/// A Certificate message body with an empty request context.
fn certificate_body(certificates: &[Certificate]) -> Result<Vec<u8>> {
    let mut list = Vec::new();
    for certificate in certificates {
        codec::put24(&mut list, &certificate.der)?;
        codec::put16(&mut list, &[])?;
        if list.len() > MAX_HANDSHAKE {
            return Err(Error::Limit);
        }
    }
    let mut body = vec![0];
    codec::put24(&mut body, &list)?;
    Ok(body)
}

fn parse_certificate_body(body: &[u8]) -> Result<Vec<Certificate>> {
    let mut reader = Reader(body);
    if !reader.vec8()?.is_empty() {
        return Err(Error::IllegalParameter);
    }
    let mut list = Reader(reader.vec24()?);
    reader.end()?;
    let mut certificates = Vec::new();
    while !list.is_empty() {
        if certificates.len() >= MAX_CERTIFICATES {
            return Err(Error::Limit);
        }
        let der = list.vec24()?;
        // No certificate extension (OCSP, SCT) is ever requested.
        if !list.vec16()?.is_empty() {
            return Err(Error::IllegalParameter);
        }
        certificates.push(Certificate::parse(der)?);
    }
    Ok(certificates)
}

fn verify_signature(
    server: bool,
    body: &[u8],
    certificate: &Certificate,
    offered: &[u16],
    hash: HashAlgorithm,
    transcript: &[u8],
) -> Result<()> {
    let mut reader = Reader(body);
    let scheme = reader.u16()?;
    let signature = reader.vec16()?;
    reader.end()?;
    if !offered.contains(&scheme) || !scheme_fits(scheme, &certificate.public_key) {
        return Err(Error::IllegalParameter);
    }
    pk::verify(
        &certificate.public_key,
        algorithm_of(scheme).ok_or(Error::IllegalParameter)?,
        &signed_content(server, hash, transcript),
        signature,
    )
    .map_err(|_| Error::InvalidSignature)
}

fn sign_transcript(
    server: bool,
    identity: &Identity,
    offered: &[u16],
    hash: HashAlgorithm,
    transcript: &[u8],
) -> Result<Vec<u8>> {
    let public = &identity.certificates[0].public_key;
    let scheme = offered
        .iter()
        .copied()
        .find(|scheme| scheme_fits(*scheme, public))
        .ok_or(Error::Unsupported)?;
    let signature = pk::sign(
        &identity.key,
        algorithm_of(scheme).ok_or(Error::Unsupported)?,
        &signed_content(server, hash, transcript),
    )?;
    let mut body = scheme.to_be_bytes().to_vec();
    codec::put16(&mut body, &signature)?;
    Ok(body)
}

impl Core {
    fn new(stage: Stage) -> Self {
        Self {
            stage,
            suite: None,
            group: None,
            alpn: None,
            server_name: None,
            resumed: false,
            retried: false,
            transcript: Vec::new(),
            pending: Vec::new(),
            schedule: None,
            client_handshake: Vec::new(),
            server_handshake: Vec::new(),
            resumption: Vec::new(),
            read: None,
            write: None,
            peer_chain: Vec::new(),
            compatibility: false,
            sent_ccs: false,
            peer_finished: false,
            read_closed: false,
            write_closed: false,
            alert: None,
        }
    }

    fn hash(&self) -> Result<HashAlgorithm> {
        self.suite.map(Suite::hash).ok_or(Error::InvalidState)
    }

    fn append(&mut self, message: &[u8]) -> Result<()> {
        if self.transcript.len() + message.len() > MAX_HANDSHAKE {
            return Err(Error::Limit);
        }
        self.transcript.extend_from_slice(message);
        Ok(())
    }

    /// Add a message to the transcript and emit its records.
    fn send(&mut self, kind: u8, body: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let message = codec::message(kind, body)?;
        if kind != codec::NEW_SESSION_TICKET && kind != codec::KEY_UPDATE {
            self.append(&message)?;
        }
        match &mut self.write {
            Some(keys) => {
                for chunk in message.chunks(MAX_PLAINTEXT) {
                    out.extend(keys.seal(HANDSHAKE, chunk, 0)?);
                }
            }
            None => {
                // The first ClientHello keeps the TLS 1.0 record version.
                let version = if kind == codec::CLIENT_HELLO && !self.retried {
                    1
                } else {
                    3
                };
                record::plaintext(HANDSHAKE, version, &message, out);
            }
        }
        Ok(())
    }

    fn send_ccs(&mut self, out: &mut Vec<u8>) {
        if self.compatibility && !self.sent_ccs {
            record::plaintext(CHANGE_CIPHER_SPEC, 3, &[1], out);
            self.sent_ccs = true;
        }
    }

    fn start_schedule(&mut self, psk: Option<&[u8]>) -> Result<()> {
        self.schedule = Some(Schedule::new(self.hash()?, psk));
        Ok(())
    }

    /// Move the key schedule to its next stage.
    fn advance(&mut self, ikm: Option<&[u8]>) -> Result<()> {
        self.schedule
            .as_mut()
            .ok_or(Error::InvalidState)?
            .advance(ikm)
    }

    /// `Derive-Secret` from the current stage over the transcript so far.
    fn derive(&self, label: &str) -> Result<Vec<u8>> {
        self.schedule
            .as_ref()
            .ok_or(Error::InvalidState)?
            .derive(label, &self.transcript)
    }

    fn protection(&self, secret: Vec<u8>) -> Result<Protection> {
        Protection::new(self.suite.ok_or(Error::InvalidState)?, secret)
    }

    /// Replace the first ClientHello by `message_hash` (RFC 8446 section 4.4.1).
    fn collapse_transcript(&mut self) -> Result<()> {
        let digest = self.hash()?.digest(&self.transcript);
        self.transcript = codec::message(codec::MESSAGE_HASH, &digest)?;
        Ok(())
    }

    /// A key change must fall on a record boundary.
    fn require_boundary(&self) -> Result<()> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(Error::InvalidState)
        }
    }

    fn check_finished(&mut self, body: &[u8], base: &[u8]) -> Result<()> {
        let expected = schedule::finished_mac(self.hash()?, base, &self.transcript)?;
        if !schedule::equal(&expected, body) {
            self.alert = Some(51);
            return Err(Error::BadDigest);
        }
        Ok(())
    }

    /// Read one record, handling compatibility records and protection.
    fn open<'a>(&mut self, input: &'a [u8]) -> Result<(u8, std::borrow::Cow<'a, [u8]>, usize)> {
        use std::borrow::Cow;
        let (header, body, total) = record::split(input)?;
        let kind = header[0];
        if kind == CHANGE_CIPHER_SPEC {
            if self.peer_finished || self.transcript.is_empty() || body != [1] {
                return Err(Error::InvalidState);
            }
            return Ok((kind, Cow::Borrowed(body), total));
        }
        match &mut self.read {
            // A peer that never derived keys reports failure in the clear.
            Some(_) if kind == ALERT && !self.peer_finished => {
                Ok((kind, Cow::Borrowed(body), total))
            }
            Some(keys) => {
                let (inner, content) = keys.open(header, body)?;
                Ok((inner, Cow::Owned(content), total))
            }
            None if kind == APPLICATION => Err(Error::InvalidState),
            None if body.len() > MAX_PLAINTEXT => Err(Error::Limit),
            None => Ok((kind, Cow::Borrowed(body), total)),
        }
    }

    fn buffer(&mut self, content: &[u8]) -> Result<()> {
        if content.is_empty() {
            return Err(Error::InvalidState);
        }
        if self.pending.len() + content.len() > MAX_HANDSHAKE {
            return Err(Error::Limit);
        }
        self.pending.extend_from_slice(content);
        Ok(())
    }

    fn next_message(&mut self) -> Result<Option<Vec<u8>>> {
        if self.pending.len() < 4 {
            return Ok(None);
        }
        let length = Reader(&self.pending[1..4]).u24()?;
        if length > MAX_HANDSHAKE - 4 {
            return Err(Error::Limit);
        }
        if self.pending.len() < 4 + length {
            return Ok(None);
        }
        Ok(Some(self.pending.drain(..4 + length).collect()))
    }

    fn peer_alert(content: &[u8]) -> Result<u8> {
        match content {
            [_, description] => Ok(*description),
            _ => Err(Error::InvalidRecord),
        }
    }
}

impl Connection {
    /// Build a client and its first flight.
    pub fn client(config: ClientConfig) -> Result<(Self, Vec<u8>)> {
        let mut core = Core::new(Stage::ServerHello);
        core.compatibility = true;
        let mut side = client::Client::new(config)?;
        let mut output = Vec::new();
        side.send_hello(&mut core, &mut output)?;
        Ok((
            Self {
                core,
                side: Side::Client(Box::new(side)),
            },
            output,
        ))
    }

    /// Build a server waiting for a ClientHello.
    pub fn server(config: ServerConfig) -> Result<Self> {
        Ok(Self {
            core: Core::new(Stage::ClientHello),
            side: Side::Server(Box::new(server::Server::new(config)?)),
        })
    }

    pub fn is_server(&self) -> bool {
        matches!(self.side, Side::Server(_))
    }

    pub fn is_complete(&self) -> bool {
        self.core.stage == Stage::Connected
    }

    pub fn cipher_suite(&self) -> Option<u16> {
        self.core.suite.map(Suite::id)
    }

    /// The (EC)DHE group.
    pub fn group(&self) -> Option<u16> {
        self.core.group
    }

    /// The negotiated application protocol.
    pub fn alpn(&self) -> Option<&[u8]> {
        self.core.alpn.as_deref()
    }

    /// The SNI name sent by the client.
    pub fn server_name(&self) -> Option<&str> {
        self.core.server_name.as_deref()
    }

    pub fn resumed(&self) -> bool {
        self.core.resumed
    }

    /// Whether this connection needed a HelloRetryRequest.
    pub fn retried(&self) -> bool {
        self.core.retried
    }

    pub fn peer_certificate(&self) -> Option<&Certificate> {
        self.core.peer_chain.first()
    }

    /// The verified path from the peer certificate to a trust anchor.
    pub fn verified_peer_chain(&self) -> &[Certificate] {
        &self.core.peer_chain
    }

    /// End the handshake when the caller's policy rejects the peer.
    pub fn reject_verified_peer(&mut self) {
        self.core.stage = Stage::Failed;
    }

    /// The most recent ticket a client received.
    pub fn take_session(&mut self) -> Option<Session> {
        match &mut self.side {
            Side::Client(client) => client.received.take(),
            Side::Server(_) => None,
        }
    }

    /// The alert record that reports the last local failure, once.
    pub fn take_alert(&mut self) -> Option<Vec<u8>> {
        let description = self.core.alert.take()?;
        let mut out = Vec::new();
        match &mut self.core.write {
            Some(keys) => out = keys.seal(ALERT, &[2, description], 0).ok()?,
            None => record::plaintext(ALERT, 3, &[2, description], &mut out),
        }
        Some(out)
    }

    fn fail<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(error) = &result
            && *error != Error::IncompleteMessage
        {
            self.core.stage = Stage::Failed;
            if self.core.alert.is_none() && !matches!(error, Error::PeerAlert(_)) {
                self.core.alert = Some(alert_for(*error));
            }
        }
        result
    }

    /// Consume handshake records and return the records to send. Once the
    /// handshake is complete this processes post-handshake messages only.
    pub fn handshake(&mut self, input: &[u8]) -> Result<HandshakeResult> {
        if self.core.stage == Stage::Failed {
            return Err(Error::InvalidState);
        }
        if self.core.stage == Stage::Connected {
            let decrypted = self.decrypt(input)?;
            if !decrypted.post_handshake {
                return self.fail(Err(Error::InvalidState));
            }
            return Ok(HandshakeResult {
                consumed: decrypted.consumed,
                output: decrypted.output,
                complete: true,
            });
        }
        let result = self.handshake_inner(input);
        self.fail(result)
    }

    fn handshake_inner(&mut self, input: &[u8]) -> Result<HandshakeResult> {
        let mut consumed = 0;
        let mut output = Vec::new();
        while consumed < input.len() && self.core.stage != Stage::Connected {
            let (kind, content, count) = match self.core.open(&input[consumed..]) {
                Err(Error::IncompleteMessage) if consumed > 0 => break,
                other => other?,
            };
            match kind {
                CHANGE_CIPHER_SPEC => {
                    // Never in the middle of a fragmented message.
                    self.core.require_boundary()?;
                }
                HANDSHAKE => {
                    self.core.buffer(&content)?;
                    while let Some(message) = self.core.next_message()? {
                        match &mut self.side {
                            Side::Client(side) => {
                                side.handle(&mut self.core, &message, &mut output)?;
                            }
                            Side::Server(side) => {
                                side.handle(&mut self.core, &message, &mut output)?;
                            }
                        }
                    }
                }
                ALERT => return Err(Error::PeerAlert(Core::peer_alert(&content)?)),
                _ => return Err(Error::InvalidState),
            }
            consumed += count;
        }
        if consumed == 0 {
            return Err(Error::IncompleteMessage);
        }
        let complete = self.core.stage == Stage::Connected;
        if complete {
            self.core.require_boundary()?;
        }
        Ok(HandshakeResult {
            consumed,
            output,
            complete,
        })
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        self.encrypt_padded(plaintext, 0)
    }

    /// Encrypt with `padding` zero octets hidden inside the record. Content and
    /// padding together stay within one record.
    pub fn encrypt_padded(&mut self, plaintext: &[u8], padding: usize) -> Result<Vec<u8>> {
        if self.core.stage != Stage::Connected || self.core.write_closed {
            return Err(Error::Closed);
        }
        let keys = self.core.write.as_mut().ok_or(Error::InvalidState)?;
        // The last records of a key are reserved for KeyUpdate and alerts.
        if keys.sequence() >= record::RECORD_LIMIT - 2 {
            return Err(Error::Limit);
        }
        keys.seal(APPLICATION, plaintext, padding)
    }

    /// Process one protected record after the handshake.
    pub fn decrypt(&mut self, input: &[u8]) -> Result<Decrypted> {
        if self.core.stage != Stage::Connected || self.core.read_closed {
            return Err(Error::Closed);
        }
        let result = self.decrypt_inner(input);
        self.fail(result)
    }

    fn decrypt_inner(&mut self, input: &[u8]) -> Result<Decrypted> {
        let (kind, content, consumed) = self.core.open(input)?;
        let mut result = Decrypted {
            consumed,
            plaintext: Vec::new(),
            closed: false,
            post_handshake: false,
            output: Vec::new(),
        };
        match kind {
            APPLICATION => {
                self.core.require_boundary()?;
                result.plaintext = content.into_owned();
            }
            ALERT => match Core::peer_alert(&content)? {
                0 => {
                    self.core.read_closed = true;
                    result.closed = true;
                }
                // user_canceled precedes close_notify and carries no data.
                90 => {}
                other => return Err(Error::PeerAlert(other)),
            },
            HANDSHAKE => {
                result.post_handshake = true;
                self.core.buffer(&content)?;
                while let Some(message) = self.core.next_message()? {
                    self.post_handshake(&message, &mut result.output)?;
                }
            }
            _ => return Err(Error::InvalidState),
        }
        Ok(result)
    }

    fn post_handshake(&mut self, message: &[u8], out: &mut Vec<u8>) -> Result<()> {
        let body = &message[4..];
        match message[0] {
            codec::NEW_SESSION_TICKET => match &mut self.side {
                Side::Client(client) => client.new_session(&self.core, body),
                Side::Server(_) => Err(Error::InvalidState),
            },
            codec::KEY_UPDATE => {
                let requested = match body {
                    [0] => false,
                    [1] => true,
                    _ => return Err(Error::IllegalParameter),
                };
                self.core.require_boundary()?;
                let next = self.core.read.as_ref().ok_or(Error::InvalidState)?.next()?;
                self.core.read = Some(next);
                if requested && !self.core.write_closed {
                    out.extend(self.update_keys(false)?);
                }
                Ok(())
            }
            _ => Err(Error::InvalidState),
        }
    }

    /// Send KeyUpdate and switch to the next write key. With `request_peer`
    /// the peer must update its own keys too.
    pub fn update_keys(&mut self, request_peer: bool) -> Result<Vec<u8>> {
        if self.core.stage != Stage::Connected || self.core.write_closed {
            return Err(Error::Closed);
        }
        let mut out = Vec::new();
        self.core
            .send(codec::KEY_UPDATE, &[u8::from(request_peer)], &mut out)?;
        let next = self
            .core
            .write
            .as_ref()
            .ok_or(Error::InvalidState)?
            .next()?;
        self.core.write = Some(next);
        Ok(out)
    }

    /// The close_notify record. Reading stays open until the peer closes.
    pub fn close(&mut self) -> Result<Vec<u8>> {
        if self.core.stage != Stage::Connected || self.core.write_closed {
            return Err(Error::Closed);
        }
        let record =
            self.core
                .write
                .as_mut()
                .ok_or(Error::InvalidState)?
                .seal(ALERT, &[1, 0], 0)?;
        self.core.write_closed = true;
        Ok(record)
    }
}
