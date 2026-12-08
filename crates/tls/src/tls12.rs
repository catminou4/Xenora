// SPDX-License-Identifier: GPL-3.0-or-later
//! TLS 1.2, restricted to P-256 ECDHE and AES-128-GCM.
use crate::pk::{self, HashAlgorithm, PublicKey, SignatureAlgorithm, SigningKey};
use crate::tls13::codec::{encode_protocol_names, protocol_names};
use crate::x509::{self, Certificate, Purpose};
use crate::{Error, Result};
use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes128Gcm, KeyInit, Nonce};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const ECDHE_ECDSA_AES128_GCM: u16 = 0xc02b;
pub const ECDHE_RSA_AES128_GCM: u16 = 0xc02f;
pub const MAX_PLAINTEXT: usize = 16_384;
pub const RECORD_HEADER: usize = 13;
pub const RECORD_TRAILER: usize = 16;
const MAX_HANDSHAKE: usize = 512 * 1024;
const MAX_CERTIFICATES: usize = 16;
const HANDSHAKE: u8 = 22;
const CCS: u8 = 20;
const ALERT: u8 = 21;
const APPLICATION: u8 = 23;

/// Client identity and trust inputs. The caller supplies fresh independent
/// random bytes and a valid uniformly generated P-256 ephemeral scalar.
pub struct ClientConfig {
    pub server_name: String,
    pub roots: Vec<Certificate>,
    pub now: i64,
    pub random: [u8; 32],
    pub ephemeral: [u8; 32],
}

/// Server certificate chain (leaf first), matching private key, and fresh
/// random/ephemeral inputs supplied by the caller.
pub struct ServerConfig {
    pub certificates: Vec<Certificate>,
    pub signing_key: SigningKey,
    pub random: [u8; 32],
    pub ephemeral: [u8; 32],
}

#[derive(Debug, PartialEq, Eq)]
pub struct HandshakeResult {
    pub consumed: usize,
    pub output: Vec<u8>,
    pub complete: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DecryptedRecord {
    pub consumed: usize,
    pub plaintext: Vec<u8>,
    pub closed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    ClientHello,
    ServerHello,
    Certificate,
    ServerKeyExchange,
    ServerHelloDone,
    ClientKeyExchange,
    ClientCcs,
    ClientFinished,
    ServerCcs,
    ServerFinished,
    Complete,
    Failed,
}

#[derive(Clone)]
enum Role {
    Client {
        roots: Vec<Certificate>,
        name: String,
        now: i64,
    },
    Server {
        certificates: Vec<Certificate>,
        key: SigningKey,
    },
}

#[derive(Clone)]
struct Traffic {
    key: [u8; 16],
    iv: [u8; 4],
    sequence: u64,
}

/// A single TLS 1.2 connection. Cloning is for staging guest buffer
/// transactions only; never expose output from both copies, since doing so
/// could reuse an authenticated-encryption nonce under the same key.
#[derive(Clone)]
pub struct TlsConnection {
    role: Role,
    state: State,
    client_random: [u8; 32],
    server_random: [u8; 32],
    ephemeral: [u8; 32],
    public: [u8; 65],
    remote_public: Option<[u8; 65]>,
    peer_chain: Vec<Certificate>,
    suite: Option<u16>,
    transcript: Vec<u8>,
    pending: Vec<u8>,
    master: [u8; 48],
    read: Option<Traffic>,
    write: Option<Traffic>,
    read_encrypted: bool,
    write_encrypted: bool,
    read_closed: bool,
    write_closed: bool,
    /// ALPN identifiers: a server's preference list, or a client's offer.
    protocols: Vec<Vec<u8>>,
    selected: Option<Vec<u8>>,
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n).ok_or(Error::InvalidRecord)?;
        self.0 = tail;
        Ok(head)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_be_bytes(
            self.take(2)?.try_into().map_err(|_| Error::InvalidRecord)?,
        ))
    }

    fn u24(&mut self) -> Result<usize> {
        let b = self.take(3)?;
        Ok((usize::from(b[0]) << 16) | (usize::from(b[1]) << 8) | usize::from(b[2]))
    }

    fn vec8(&mut self) -> Result<&'a [u8]> {
        let len = usize::from(self.byte()?);
        self.take(len)
    }

    fn vec16(&mut self) -> Result<&'a [u8]> {
        let len = usize::from(self.u16()?);
        self.take(len)
    }

    fn end(&self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Error::InvalidRecord)
        }
    }
}

fn put24(out: &mut Vec<u8>, n: usize) {
    let bytes = (n as u32).to_be_bytes();
    out.extend_from_slice(&bytes[1..]);
}

fn put16(out: &mut Vec<u8>, bytes: &[u8]) -> Result<()> {
    out.extend_from_slice(
        &u16::try_from(bytes.len())
            .map_err(|_| Error::Limit)?
            .to_be_bytes(),
    );
    out.extend_from_slice(bytes);
    Ok(())
}

fn extension(out: &mut Vec<u8>, kind: u16, bytes: &[u8]) -> Result<()> {
    out.extend_from_slice(&kind.to_be_bytes());
    put16(out, bytes)
}

/// RFC 5246 P_SHA256, including the label directly before the seed.
pub fn tls_prf(secret: &[u8], label: &[u8], seed: &[u8], out: &mut [u8]) {
    let hmac = |parts: &[&[u8]]| {
        let mut mac =
            <Hmac<Sha256> as Mac>::new_from_slice(secret).expect("HMAC accepts all key lengths");
        for part in parts {
            mac.update(part);
        }
        mac.finalize().into_bytes()
    };
    let mut a = hmac(&[label, seed]);
    for chunk in out.chunks_mut(32) {
        chunk.copy_from_slice(&hmac(&[&a, label, seed])[..chunk.len()]);
        a = hmac(&[&a]);
    }
}

fn wire(kind: u8, bytes: &[u8]) -> Result<Vec<u8>> {
    let len = u16::try_from(bytes.len()).map_err(|_| Error::Limit)?;
    let mut out = vec![kind, 3, 3];
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(out)
}

fn valid_dns_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 253
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

fn record(input: &[u8]) -> Result<(u8, &[u8], usize)> {
    versioned_record(input, false)
}

/// A server accepts any 3.x record version on the ClientHello (RFC 5246
/// appendix E.1).
fn versioned_record(input: &[u8], first_flight: bool) -> Result<(u8, &[u8], usize)> {
    let header = input.get(..5).ok_or(Error::IncompleteMessage)?;
    if header[1] != 3 || (header[2] != 3 && !(first_flight && header[0] == HANDSHAKE)) {
        return Err(Error::InvalidRecord);
    }
    let len = usize::from(u16::from_be_bytes([header[3], header[4]]));
    if len > MAX_PLAINTEXT + 24 {
        return Err(Error::Limit);
    }
    let consumed = 5 + len;
    Ok((
        header[0],
        input.get(5..consumed).ok_or(Error::IncompleteMessage)?,
        consumed,
    ))
}

impl Traffic {
    fn new(key: &[u8], iv: &[u8]) -> Result<Self> {
        Ok(Self {
            key: key.try_into().map_err(|_| Error::InvalidInput)?,
            iv: iv.try_into().map_err(|_| Error::InvalidInput)?,
            sequence: 0,
        })
    }

    fn aad(&self, kind: u8, len: usize) -> Result<[u8; 13]> {
        let mut aad = [0; 13];
        aad[..8].copy_from_slice(&self.sequence.to_be_bytes());
        aad[8..11].copy_from_slice(&[kind, 3, 3]);
        aad[11..].copy_from_slice(&u16::try_from(len).map_err(|_| Error::Limit)?.to_be_bytes());
        Ok(aad)
    }

    fn nonce(&self, explicit: &[u8]) -> [u8; 12] {
        let mut nonce = [0; 12];
        nonce[..4].copy_from_slice(&self.iv);
        nonce[4..].copy_from_slice(explicit);
        nonce
    }

    fn seal(&mut self, kind: u8, plain: &[u8]) -> Result<Vec<u8>> {
        if plain.len() > MAX_PLAINTEXT || self.sequence == u64::MAX {
            return Err(Error::Limit);
        }
        let explicit = self.sequence.to_be_bytes();
        let aad = self.aad(kind, plain.len())?;
        let nonce = self.nonce(&explicit);
        let result = Aes128Gcm::new_from_slice(&self.key)
            .map_err(|_| Error::InvalidKey)?
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plain,
                    aad: &aad,
                },
            )
            .map_err(|_| Error::BadDigest)?;
        let mut bytes = explicit.to_vec();
        bytes.extend_from_slice(&result);
        self.sequence += 1;
        wire(kind, &bytes)
    }

    fn open(&mut self, kind: u8, bytes: &[u8]) -> Result<Vec<u8>> {
        if bytes.len() < 24 || bytes.len() > MAX_PLAINTEXT + 24 || self.sequence == u64::MAX {
            return Err(Error::InvalidRecord);
        }
        let (explicit, cipher) = bytes.split_at(8);
        let aad = self.aad(kind, cipher.len() - 16)?;
        let nonce = self.nonce(explicit);
        let result = Aes128Gcm::new_from_slice(&self.key)
            .map_err(|_| Error::InvalidKey)?
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: cipher,
                    aad: &aad,
                },
            )
            .map_err(|_| Error::BadDigest)?;
        self.sequence += 1;
        Ok(result)
    }
}

impl TlsConnection {
    fn new(role: Role, random: [u8; 32], ephemeral: [u8; 32]) -> Result<Self> {
        let client = matches!(role, Role::Client { .. });
        Ok(Self {
            role,
            state: if client {
                State::ServerHello
            } else {
                State::ClientHello
            },
            client_random: if client { random } else { [0; 32] },
            server_random: if client { [0; 32] } else { random },
            ephemeral,
            public: pk::p256_public(&ephemeral)?,
            remote_public: None,
            peer_chain: Vec::new(),
            suite: None,
            transcript: Vec::new(),
            pending: Vec::new(),
            master: [0; 48],
            read: None,
            write: None,
            read_encrypted: false,
            write_encrypted: false,
            read_closed: false,
            write_closed: false,
            protocols: Vec::new(),
            selected: None,
        })
    }

    pub fn client(config: ClientConfig) -> Result<(Self, Vec<u8>)> {
        Self::client_offering(config, Vec::new())
    }

    /// A client whose ClientHello offers `protocols` (RFC 7301).
    pub(crate) fn client_offering(
        config: ClientConfig,
        protocols: Vec<Vec<u8>>,
    ) -> Result<(Self, Vec<u8>)> {
        let ip_name = config.server_name.parse::<std::net::IpAddr>().is_ok();
        if !ip_name && !valid_dns_name(&config.server_name) {
            return Err(Error::InvalidInput);
        }
        if config.roots.len() > 64 {
            return Err(Error::Limit);
        }
        let mut connection = Self::new(
            Role::Client {
                roots: config.roots,
                name: config.server_name,
                now: config.now,
            },
            config.random,
            config.ephemeral,
        )?;
        let Role::Client { name, .. } = &connection.role else {
            return Err(Error::InvalidState);
        };
        let mut hello = vec![3, 3];
        hello.extend_from_slice(&connection.client_random);
        hello.push(0);
        put16(&mut hello, &[0xc0, 0x2b, 0xc0, 0x2f, 0, 0xff])?;
        hello.extend_from_slice(&[1, 0]);
        let mut ext = Vec::new();
        if !ip_name {
            let mut host = vec![0];
            put16(&mut host, name.as_bytes())?;
            let mut names = Vec::new();
            put16(&mut names, &host)?;
            extension(&mut ext, 0, &names)?;
        }
        extension(&mut ext, 10, &[0, 2, 0, 23])?;
        extension(&mut ext, 11, &[1, 0])?;
        extension(&mut ext, 13, &[0, 4, 4, 3, 4, 1])?;
        if !protocols.is_empty() {
            extension(&mut ext, 16, &encode_protocol_names(&protocols)?)?;
        }
        connection.protocols = protocols;
        put16(&mut hello, &ext)?;
        let mut output = Vec::new();
        connection.send_handshake(1, &hello, &mut output)?;
        Ok((connection, output))
    }

    /// Continue a client whose ClientHello `message` was sent by the combined
    /// TLS 1.2 and 1.3 offer. `config.random` and `config.ephemeral` must be
    /// the values used for that message.
    pub(crate) fn client_after_hello(
        config: ClientConfig,
        protocols: Vec<Vec<u8>>,
        message: &[u8],
    ) -> Result<Self> {
        let mut connection = Self::new(
            Role::Client {
                roots: config.roots,
                name: config.server_name,
                now: config.now,
            },
            config.random,
            config.ephemeral,
        )?;
        connection.append_transcript(message)?;
        connection.protocols = protocols;
        Ok(connection)
    }

    pub fn server(config: ServerConfig) -> Result<Self> {
        if config.certificates.is_empty() || config.certificates.len() > MAX_CERTIFICATES {
            return Err(Error::InvalidCertificate);
        }
        let matching = match (&config.certificates[0].public_key, &config.signing_key) {
            (PublicKey::P256(public), SigningKey::P256(secret)) => {
                *public == pk::p256_public(secret)?
            }
            (
                PublicKey::Rsa { modulus, .. },
                SigningKey::Rsa {
                    modulus: private_modulus,
                    ..
                },
            ) => {
                if modulus != private_modulus {
                    false
                } else {
                    let alg = SignatureAlgorithm::RsaPkcs1(HashAlgorithm::Sha256);
                    let challenge = b"Xenora TLS 1.2 server key consistency";
                    pk::sign(&config.signing_key, alg, challenge)
                        .and_then(|signature| {
                            pk::verify(
                                &config.certificates[0].public_key,
                                alg,
                                challenge,
                                &signature,
                            )
                        })
                        .is_ok()
                }
            }
            _ => false,
        };
        if !matching {
            return Err(Error::InvalidKey);
        }
        Self::new(
            Role::Server {
                certificates: config.certificates,
                key: config.signing_key,
            },
            config.random,
            config.ephemeral,
        )
    }

    /// Set the ALPN identifiers before the peer's hello arrives: a server
    /// selects from them in this order.
    pub(crate) fn set_protocols(&mut self, protocols: Vec<Vec<u8>>) {
        self.protocols = protocols;
    }

    /// The negotiated ALPN identifier.
    pub fn alpn(&self) -> Option<&[u8]> {
        self.selected.as_deref()
    }

    pub fn is_complete(&self) -> bool {
        self.state == State::Complete
    }

    pub fn peer_certificate(&self) -> Option<&Certificate> {
        self.peer_chain.first()
    }

    /// The bounded leaf-to-anchor path verified during peer authentication.
    /// Empty until a client's server Certificate message has been validated.
    pub fn verified_peer_chain(&self) -> &[Certificate] {
        &self.peer_chain
    }

    /// End the handshake when the caller's session policy rejects the path.
    /// Any staged outbound handshake bytes must be discarded by the caller.
    pub fn reject_verified_peer(&mut self) {
        self.state = State::Failed;
    }

    pub fn cipher_suite(&self) -> Option<u16> {
        self.suite
    }

    fn append_transcript(&mut self, data: &[u8]) -> Result<()> {
        if self.transcript.len() + data.len() > MAX_HANDSHAKE {
            return Err(Error::Limit);
        }
        self.transcript.extend_from_slice(data);
        Ok(())
    }

    fn send_handshake(&mut self, kind: u8, bytes: &[u8], out: &mut Vec<u8>) -> Result<()> {
        if bytes.len() > MAX_HANDSHAKE {
            return Err(Error::Limit);
        }
        let mut message = vec![kind];
        put24(&mut message, bytes.len());
        message.extend_from_slice(bytes);
        self.append_transcript(&message)?;
        for chunk in message.chunks(MAX_PLAINTEXT) {
            out.extend(self.send_record(HANDSHAKE, chunk)?);
        }
        Ok(())
    }

    fn send_record(&mut self, kind: u8, bytes: &[u8]) -> Result<Vec<u8>> {
        if self.write_encrypted {
            self.write
                .as_mut()
                .ok_or(Error::InvalidState)?
                .seal(kind, bytes)
        } else {
            wire(kind, bytes)
        }
    }

    fn receive_record(&mut self, kind: u8, bytes: &[u8]) -> Result<Vec<u8>> {
        if self.read_encrypted {
            self.read
                .as_mut()
                .ok_or(Error::InvalidState)?
                .open(kind, bytes)
        } else if bytes.len() <= MAX_PLAINTEXT {
            Ok(bytes.to_vec())
        } else {
            Err(Error::Limit)
        }
    }

    pub fn handshake(&mut self, input: &[u8]) -> Result<HandshakeResult> {
        let result = self.handshake_inner(input);
        if let Err(error) = &result
            && *error != Error::IncompleteMessage
        {
            self.state = State::Failed;
        }
        result
    }

    fn handshake_inner(&mut self, input: &[u8]) -> Result<HandshakeResult> {
        if matches!(self.state, State::Failed | State::Complete) {
            return Err(Error::InvalidState);
        }
        let mut consumed = 0;
        let mut output = Vec::new();
        while consumed < input.len() && !self.is_complete() {
            let first_flight = self.state == State::ClientHello;
            let (kind, bytes, count) = match versioned_record(&input[consumed..], first_flight) {
                Err(Error::IncompleteMessage) if consumed > 0 => break,
                other => other?,
            };
            let plain = self.receive_record(kind, bytes)?;
            match kind {
                HANDSHAKE => {
                    if plain.is_empty() {
                        return Err(Error::InvalidRecord);
                    }
                    if self.pending.len() + plain.len() > MAX_HANDSHAKE {
                        return Err(Error::Limit);
                    }
                    self.pending.extend_from_slice(&plain);
                    while self.pending.len() >= 4 {
                        let length = (usize::from(self.pending[1]) << 16)
                            | (usize::from(self.pending[2]) << 8)
                            | usize::from(self.pending[3]);
                        if length > MAX_HANDSHAKE - 4 {
                            return Err(Error::Limit);
                        }
                        if self.pending.len() < 4 + length {
                            break;
                        }
                        let message: Vec<_> = self.pending.drain(..4 + length).collect();
                        self.handle_handshake(&message, &mut output)?;
                    }
                }
                CCS => {
                    if !self.pending.is_empty() || self.read_encrypted || plain != [1] {
                        return Err(Error::InvalidRecord);
                    }
                    self.state = match self.state {
                        State::ClientCcs => State::ClientFinished,
                        State::ServerCcs => State::ServerFinished,
                        _ => return Err(Error::InvalidState),
                    };
                    self.read_encrypted = true;
                }
                _ => return Err(Error::InvalidRecord),
            }
            consumed += count;
        }
        if consumed == 0 {
            return Err(Error::IncompleteMessage);
        }
        if self.is_complete() && !self.pending.is_empty() {
            return Err(Error::InvalidRecord);
        }
        Ok(HandshakeResult {
            consumed,
            output,
            complete: self.is_complete(),
        })
    }

    fn handle_handshake(&mut self, message: &[u8], output: &mut Vec<u8>) -> Result<()> {
        let body = &message[4..];
        match (self.state, message[0]) {
            (State::ClientHello, 1) => {
                self.parse_client_hello(body)?;
                self.append_transcript(message)?;
                self.server_flight(output)?;
                self.state = State::ClientKeyExchange;
            }
            (State::ServerHello, 2) => {
                self.parse_server_hello(body)?;
                self.append_transcript(message)?;
                self.state = State::Certificate;
            }
            (State::Certificate, 11) => {
                self.parse_certificates(body)?;
                self.append_transcript(message)?;
                self.state = State::ServerKeyExchange;
            }
            (State::ServerKeyExchange, 12) => {
                self.parse_server_key(body)?;
                self.append_transcript(message)?;
                self.state = State::ServerHelloDone;
            }
            (State::ServerHelloDone, 14) if body.is_empty() => {
                self.append_transcript(message)?;
                let mut key = vec![65];
                key.extend_from_slice(&self.public);
                self.send_handshake(16, &key, output)?;
                self.derive_keys()?;
                self.send_finished(true, output)?;
                self.state = State::ServerCcs;
            }
            (State::ClientKeyExchange, 16) => {
                let mut r = Reader(body);
                self.remote_public = Some(r.vec8()?.try_into().map_err(|_| Error::InvalidKey)?);
                r.end()?;
                self.append_transcript(message)?;
                self.derive_keys()?;
                self.state = State::ClientCcs;
            }
            (State::ClientFinished | State::ServerFinished, 20) if self.read_encrypted => {
                let client = self.state == State::ClientFinished;
                if body.len() != 12 {
                    return Err(Error::InvalidRecord);
                }
                // Finished is compared through an HMAC verification to avoid data-dependent compares.
                let expected = self.finished(client);
                let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&self.master)
                    .map_err(|_| Error::InvalidKey)?;
                mac.update(&expected);
                let tag = mac.finalize().into_bytes();
                let mut verifier = <Hmac<Sha256> as Mac>::new_from_slice(&self.master)
                    .map_err(|_| Error::InvalidKey)?;
                verifier.update(body);
                verifier.verify_slice(&tag).map_err(|_| Error::BadDigest)?;
                self.append_transcript(message)?;
                if client {
                    self.send_finished(false, output)?;
                }
                self.state = State::Complete;
            }
            _ => return Err(Error::InvalidState),
        }
        Ok(())
    }

    fn parse_client_hello(&mut self, body: &[u8]) -> Result<()> {
        let mut r = Reader(body);
        if r.u16()? != 0x0303 {
            return Err(Error::Unsupported);
        }
        self.client_random.copy_from_slice(r.take(32)?);
        if r.vec8()?.len() > 32 {
            return Err(Error::InvalidRecord);
        }
        let suites = r.vec16()?;
        if suites.is_empty() || !suites.len().is_multiple_of(2) || !r.vec8()?.contains(&0) {
            return Err(Error::InvalidRecord);
        }
        let Role::Server { key, .. } = &self.role else {
            return Err(Error::InvalidState);
        };
        let (suite, algorithm) = match key {
            SigningKey::P256(_) => (ECDHE_ECDSA_AES128_GCM, [4, 3]),
            SigningKey::Rsa { .. } => (ECDHE_RSA_AES128_GCM, [4, 1]),
            // The TLS 1.2 profile has no P-384 or Ed25519 suites.
            SigningKey::P384(_) | SigningKey::Ed25519(_) => return Err(Error::Unsupported),
        };
        if !suites.as_chunks::<2>().0.contains(&suite.to_be_bytes()) {
            return Err(Error::Unsupported);
        }
        let mut groups = false;
        let mut signatures = false;
        let mut point_formats = true;
        let mut reneg = suites.as_chunks::<2>().0.contains(&[0, 0xff]);
        let mut offered = None;
        if !r.0.is_empty() {
            let mut extensions = Reader(r.vec16()?);
            let mut seen = BTreeSet::new();
            while !extensions.0.is_empty() {
                let typ = extensions.u16()?;
                let data = extensions.vec16()?;
                if !seen.insert(typ) {
                    return Err(Error::InvalidRecord);
                }
                match typ {
                    0 => {
                        let mut ext = Reader(data);
                        let mut names = Reader(ext.vec16()?);
                        ext.end()?;
                        if names.byte()? != 0 {
                            return Err(Error::InvalidRecord);
                        }
                        let hostname = std::str::from_utf8(names.vec16()?)
                            .map_err(|_| Error::InvalidRecord)?;
                        if !valid_dns_name(hostname) || hostname.parse::<std::net::IpAddr>().is_ok()
                        {
                            return Err(Error::InvalidRecord);
                        }
                        names.end()?;
                    }
                    10 | 13 => {
                        let mut ext = Reader(data);
                        let values = ext.vec16()?;
                        ext.end()?;
                        if values.is_empty() || !values.len().is_multiple_of(2) {
                            return Err(Error::InvalidRecord);
                        }
                        if typ == 10 {
                            groups = values.as_chunks::<2>().0.contains(&[0, 23]);
                        } else {
                            signatures = values.as_chunks::<2>().0.contains(&algorithm);
                        }
                    }
                    11 => {
                        let mut ext = Reader(data);
                        point_formats = ext.vec8()?.contains(&0);
                        ext.end()?;
                    }
                    0xff01 => {
                        if data != [0] {
                            return Err(Error::InvalidRecord);
                        }
                        reneg = true;
                    }
                    16 => offered = Some(protocol_names(data)?),
                    _ => {}
                }
            }
        }
        r.end()?;
        if !groups || !signatures || !point_formats || !reneg {
            return Err(Error::Unsupported);
        }
        // RFC 7301 section 3.2: pick in server preference order, and fail
        // rather than continue without a common protocol.
        if let Some(offered) = offered
            && !self.protocols.is_empty()
        {
            let chosen = self
                .protocols
                .iter()
                .find(|protocol| offered.contains(protocol))
                .ok_or(Error::NoApplicationProtocol)?;
            self.selected = Some(chosen.clone());
        }
        self.suite = Some(suite);
        Ok(())
    }

    fn parse_server_hello(&mut self, body: &[u8]) -> Result<()> {
        let mut r = Reader(body);
        if r.u16()? != 0x0303 {
            return Err(Error::Unsupported);
        }
        self.server_random.copy_from_slice(r.take(32)?);
        if r.vec8()?.len() > 32 {
            return Err(Error::InvalidRecord);
        }
        let suite = r.u16()?;
        if ![ECDHE_ECDSA_AES128_GCM, ECDHE_RSA_AES128_GCM].contains(&suite) || r.byte()? != 0 {
            return Err(Error::Unsupported);
        }
        let mut reneg = false;
        if !r.0.is_empty() {
            let mut extensions = Reader(r.vec16()?);
            let mut seen = BTreeSet::new();
            while !extensions.0.is_empty() {
                let typ = extensions.u16()?;
                let data = extensions.vec16()?;
                if !seen.insert(typ) {
                    return Err(Error::InvalidRecord);
                }
                match typ {
                    0 if data.is_empty()
                        && matches!(&self.role, Role::Client { name, .. }
                            if name.parse::<std::net::IpAddr>().is_err()) => {}
                    11 => {
                        let mut ext = Reader(data);
                        if !ext.vec8()?.contains(&0) {
                            return Err(Error::Unsupported);
                        }
                        ext.end()?;
                    }
                    0xff01 if data == [0] => reneg = true,
                    16 if !self.protocols.is_empty() => {
                        let names = protocol_names(data)?;
                        let [name] = names.as_slice() else {
                            return Err(Error::InvalidRecord);
                        };
                        if !self.protocols.iter().any(|offered| offered == name) {
                            return Err(Error::IllegalParameter);
                        }
                        self.selected = Some(name.clone());
                    }
                    _ => return Err(Error::Unsupported),
                }
            }
        }
        r.end()?;
        if !reneg {
            return Err(Error::Unsupported);
        }
        self.suite = Some(suite);
        Ok(())
    }

    fn signature_algorithm(&self) -> Result<(SignatureAlgorithm, [u8; 2])> {
        match self.suite {
            Some(ECDHE_ECDSA_AES128_GCM) => {
                Ok((SignatureAlgorithm::Ecdsa(HashAlgorithm::Sha256), [4, 3]))
            }
            Some(ECDHE_RSA_AES128_GCM) => {
                Ok((SignatureAlgorithm::RsaPkcs1(HashAlgorithm::Sha256), [4, 1]))
            }
            _ => Err(Error::InvalidState),
        }
    }

    fn signed_parameters(&self, parameters: &[u8]) -> Vec<u8> {
        let mut signed = self.client_random.to_vec();
        signed.extend_from_slice(&self.server_random);
        signed.extend_from_slice(parameters);
        signed
    }

    fn server_flight(&mut self, output: &mut Vec<u8>) -> Result<()> {
        let mut hello = vec![3, 3];
        hello.extend_from_slice(&self.server_random);
        hello.push(0);
        hello.extend_from_slice(&self.suite.ok_or(Error::InvalidState)?.to_be_bytes());
        hello.push(0);
        let mut ext = Vec::new();
        extension(&mut ext, 0xff01, &[0])?;
        if let Some(name) = &self.selected {
            let list = encode_protocol_names(std::slice::from_ref(name))?;
            extension(&mut ext, 16, &list)?;
        }
        put16(&mut hello, &ext)?;
        let (algorithm, encoding) = self.signature_algorithm()?;
        let Role::Server { certificates, key } = &self.role else {
            return Err(Error::InvalidState);
        };
        let mut cert_list = Vec::new();
        for certificate in certificates {
            if certificate.der.len() > MAX_HANDSHAKE
                || cert_list.len() + certificate.der.len() > MAX_HANDSHAKE
            {
                return Err(Error::Limit);
            }
            put24(&mut cert_list, certificate.der.len());
            cert_list.extend_from_slice(&certificate.der);
        }
        let mut certs = Vec::new();
        put24(&mut certs, cert_list.len());
        certs.extend(cert_list);
        let mut params = vec![3, 0, 23, 65];
        params.extend_from_slice(&self.public);
        let signature = pk::sign(key, algorithm, &self.signed_parameters(&params))?;
        params.extend_from_slice(&encoding);
        put16(&mut params, &signature)?;
        self.send_handshake(2, &hello, output)?;
        self.send_handshake(11, &certs, output)?;
        self.send_handshake(12, &params, output)?;
        self.send_handshake(14, &[], output)
    }

    fn parse_certificates(&mut self, body: &[u8]) -> Result<()> {
        let mut r = Reader(body);
        let len = r.u24()?;
        let mut list = Reader(r.take(len)?);
        r.end()?;
        let mut certificates = Vec::new();
        while !list.0.is_empty() {
            if certificates.len() >= MAX_CERTIFICATES {
                return Err(Error::Limit);
            }
            let len = list.u24()?;
            certificates.push(Certificate::parse(list.take(len)?)?);
        }
        let (leaf, intermediates) = certificates
            .split_first()
            .ok_or(Error::InvalidCertificate)?;
        let Role::Client { roots, name, now } = &self.role else {
            return Err(Error::InvalidState);
        };
        self.peer_chain = x509::verify_chain(
            leaf,
            intermediates,
            roots,
            *now,
            Purpose::ServerAuth,
            Some(name),
        )?;
        Ok(())
    }

    fn parse_server_key(&mut self, body: &[u8]) -> Result<()> {
        let mut r = Reader(body);
        if r.take(3)? != [3, 0, 23] {
            return Err(Error::Unsupported);
        }
        let public: [u8; 65] = r.vec8()?.try_into().map_err(|_| Error::InvalidKey)?;
        let parameters = &body[..69];
        let (algorithm, encoding) = self.signature_algorithm()?;
        if r.take(2)? != encoding {
            return Err(Error::Unsupported);
        }
        let signature = r.vec16()?;
        r.end()?;
        let peer = self.peer_certificate().ok_or(Error::InvalidState)?;
        pk::verify(
            &peer.public_key,
            algorithm,
            &self.signed_parameters(parameters),
            signature,
        )?;
        self.remote_public = Some(public);
        Ok(())
    }

    fn derive_keys(&mut self) -> Result<()> {
        let shared = pk::p256_shared(
            &self.ephemeral,
            &self.remote_public.ok_or(Error::InvalidState)?,
        )?;
        let mut seed = self.client_random.to_vec();
        seed.extend_from_slice(&self.server_random);
        tls_prf(&shared, b"master secret", &seed, &mut self.master);
        let mut seed = self.server_random.to_vec();
        seed.extend_from_slice(&self.client_random);
        let mut block = [0; 40];
        tls_prf(&self.master, b"key expansion", &seed, &mut block);
        let client = Traffic::new(&block[..16], &block[32..36])?;
        let server = Traffic::new(&block[16..32], &block[36..40])?;
        (self.write, self.read) = if matches!(self.role, Role::Client { .. }) {
            (Some(client), Some(server))
        } else {
            (Some(server), Some(client))
        };
        Ok(())
    }

    fn finished(&self, client: bool) -> [u8; 12] {
        let mut result = [0; 12];
        let label: &[u8] = if client {
            b"client finished"
        } else {
            b"server finished"
        };
        tls_prf(
            &self.master,
            label,
            &Sha256::digest(&self.transcript),
            &mut result,
        );
        result
    }

    fn send_finished(&mut self, client: bool, output: &mut Vec<u8>) -> Result<()> {
        output.extend(self.send_record(CCS, &[1])?);
        self.write_encrypted = true;
        self.send_handshake(20, &self.finished(client), output)
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        if !self.is_complete() || self.write_closed || self.read_closed {
            return Err(Error::Closed);
        }
        self.send_record(APPLICATION, plaintext)
    }

    pub fn decrypt(&mut self, input: &[u8]) -> Result<DecryptedRecord> {
        if !self.is_complete() || self.read_closed {
            return Err(Error::Closed);
        }
        let result = self.decrypt_inner(input);
        if let Err(error) = &result
            && *error != Error::IncompleteMessage
        {
            self.state = State::Failed;
        }
        result
    }

    fn decrypt_inner(&mut self, input: &[u8]) -> Result<DecryptedRecord> {
        let (kind, bytes, consumed) = record(input)?;
        let plaintext = self.receive_record(kind, bytes)?;
        match kind {
            APPLICATION => Ok(DecryptedRecord {
                consumed,
                plaintext,
                closed: false,
            }),
            ALERT if plaintext == [1, 0] => {
                self.read_closed = true;
                Ok(DecryptedRecord {
                    consumed,
                    plaintext: Vec::new(),
                    closed: true,
                })
            }
            _ => Err(Error::InvalidRecord),
        }
    }

    pub fn close(&mut self) -> Result<Vec<u8>> {
        if !self.is_complete() || self.write_closed {
            return Err(Error::Closed);
        }
        let record = self.send_record(ALERT, &[1, 0])?;
        self.write_closed = true;
        Ok(record)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aes_gcm_nist_zero_key_and_nonce() {
        // SP 800-38D AES-GCM 128-bit key, 96-bit nonce and empty plaintext.
        let actual = Aes128Gcm::new_from_slice(&[0; 16])
            .unwrap()
            .encrypt(Nonce::from_slice(&[0; 12]), &[][..])
            .unwrap();
        assert_eq!(
            actual,
            [
                0x58, 0xe2, 0xfc, 0xce, 0xfa, 0x7e, 0x30, 0x61, 0x36, 0x7f, 0x1d, 0x57, 0xa4, 0xe7,
                0x45, 0x5a
            ]
        );
    }

    #[test]
    fn record_tamper_and_replay() {
        let mut writer = Traffic::new(&[11; 16], &[22; 4]).unwrap();
        let mut reader = Traffic::new(&[11; 16], &[22; 4]).unwrap();
        let encoded = writer.seal(APPLICATION, b"hello").unwrap();
        // Independent native OpenSSL AES-128-GCM calculation over RFC 5288
        // nonce and RFC 5246 sequence/type/version/length additional data.
        assert_eq!(
            encoded,
            [
                0x17, 3, 3, 0, 0x1d, 0, 0, 0, 0, 0, 0, 0, 0, 0x09, 0xd0, 0x5f, 0xaa, 0x8f, 0xd2,
                0x61, 0x21, 0x6c, 0x6c, 0xa0, 0xdd, 0x50, 0xf4, 0x5f, 0xd2, 0xa2, 0xfa, 0xb5, 0xe4,
                0xed,
            ]
        );
        let (_, bytes, _) = record(&encoded).unwrap();
        let mut corrupt = bytes.to_vec();
        corrupt[9] ^= 1;
        assert_eq!(reader.open(APPLICATION, &corrupt), Err(Error::BadDigest));
        assert_eq!(reader.open(APPLICATION, bytes).unwrap(), b"hello");
        assert_eq!(reader.open(APPLICATION, bytes), Err(Error::BadDigest));
    }

    #[test]
    fn record_truncation() {
        let encoded = wire(HANDSHAKE, &[1, 2, 3]).unwrap();
        for n in 0..encoded.len() {
            assert_eq!(record(&encoded[..n]), Err(Error::IncompleteMessage));
        }
        assert_eq!(record(&encoded).unwrap(), (HANDSHAKE, &[1, 2, 3][..], 8));
    }
}
