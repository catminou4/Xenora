// SPDX-License-Identifier: GPL-3.0-or-later
//! Version selection between [`crate::tls12`] and [`crate::tls13`].
//!
//! A client enabled for both sends one TLS 1.3 ClientHello that also offers the
//! TLS 1.2 suites, and chooses the engine from the ServerHello. A server chooses
//! from the ClientHello, and writes the RFC 8446 section 4.1.3 downgrade
//! sentinel into its random when it could have spoken TLS 1.3.
//!
//! The TLS 1.2 engine has no tickets, key updates or client certificates.
use crate::tls12::{self, HandshakeResult, TlsConnection};
use crate::tls13::{self, Decrypted, Session};
use crate::x509::Certificate;
use crate::{Error, Result};

pub const TLS12: u16 = 0x0303;
pub const TLS13: u16 = 0x0304;

/// The enabled protocol versions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Versions {
    pub tls12: bool,
    pub tls13: bool,
}

#[derive(Clone)]
enum Engine {
    Tls12(Box<TlsConnection>),
    Tls13(Box<tls13::Connection>),
    /// A client that offered both versions, with what TLS 1.2 would need.
    Offered {
        engine: Box<tls13::Connection>,
        legacy: Box<LegacyClient>,
    },
    /// A server enabled for both versions, waiting for the ClientHello.
    Accepting(Box<tls13::ServerConfig>),
}

#[derive(Clone)]
struct LegacyClient {
    server_name: String,
    roots: Vec<Certificate>,
    now: i64,
    random: [u8; 32],
    ephemeral: [u8; 32],
    protocols: Vec<Vec<u8>>,
    hello: Vec<u8>,
}

/// A client or server connection of whichever version was negotiated. Cloning
/// stages guest buffer transactions only; never send output from both copies.
#[derive(Clone)]
pub struct Connection {
    engine: Engine,
}

fn legacy_server(mut config: tls13::ServerConfig, sentinel: bool) -> Result<TlsConnection> {
    // The TLS 1.2 engine cannot ask for a client certificate. Failing is
    // better than silently admitting an anonymous client.
    if config.client_auth.is_some() {
        return Err(Error::Unsupported);
    }
    if sentinel {
        config.random[24..].copy_from_slice(&tls13::DOWNGRADE_TLS12);
    }
    let mut server = TlsConnection::server(tls12::ServerConfig {
        certificates: config.identity.certificates,
        signing_key: config.identity.key,
        random: config.random,
        ephemeral: config.p256,
    })?;
    server.set_protocols(config.alpn);
    Ok(server)
}

/// The body of the hello message of `kind` at the start of `input`,
/// reassembled across records. `Ok(None)` if the input starts with something
/// else, which is left for an engine to refuse.
fn hello(input: &[u8], kind: u8) -> Result<Option<Vec<u8>>> {
    let mut message = Vec::new();
    let mut at = 0;
    loop {
        let (header, body, total) = tls13::split(&input[at..])?;
        if header[0] != 22 || body.is_empty() {
            return Ok(None);
        }
        message.extend_from_slice(body);
        at += total;
        if message[0] != kind {
            return Ok(None);
        }
        if message.len() >= 4 {
            let length = usize::from(message[1]) << 16
                | usize::from(message[2]) << 8
                | usize::from(message[3]);
            if length > 128 * 1024 {
                return Err(Error::Limit);
            }
            if message.len() >= 4 + length {
                message.truncate(4 + length);
                return Ok(Some(message.split_off(4)));
            }
        }
    }
}

/// The body of the `supported_versions` extension of a hello, if any. Malformed
/// hellos report none; the engine that receives them refuses them.
fn supported_versions(body: &[u8], kind: u8) -> Option<Vec<u8>> {
    let take = |at: &mut usize, count: usize| -> Option<&[u8]> {
        let bytes = body.get(*at..*at + count)?;
        *at += count;
        Some(bytes)
    };
    let number = |bytes: &[u8]| bytes.iter().fold(0usize, |n, b| n << 8 | usize::from(*b));
    let mut at = 0;
    take(&mut at, 34)?;
    let session = number(take(&mut at, 1)?);
    take(&mut at, session)?;
    if kind == 1 {
        let suites = number(take(&mut at, 2)?);
        take(&mut at, suites)?;
        let compression = number(take(&mut at, 1)?);
        take(&mut at, compression)?;
    } else {
        take(&mut at, 3)?;
    }
    let total = number(take(&mut at, 2)?);
    let end = at + total;
    while at < end {
        let extension = number(take(&mut at, 2)?);
        let length = number(take(&mut at, 2)?);
        let data = take(&mut at, length)?;
        if extension == 43 {
            return Some(data.to_vec());
        }
    }
    None
}

impl Connection {
    /// Build a client and its ClientHello.
    pub fn client(versions: Versions, mut config: tls13::ClientConfig) -> Result<(Self, Vec<u8>)> {
        if !versions.tls13 {
            if !versions.tls12 {
                return Err(Error::Unsupported);
            }
            let (engine, output) = TlsConnection::client_offering(
                tls12::ClientConfig {
                    server_name: config.server_name,
                    roots: config.roots,
                    now: config.now,
                    random: config.random,
                    ephemeral: config.p256,
                },
                config.alpn,
            )?;
            return Ok((
                Self {
                    engine: Engine::Tls12(Box::new(engine)),
                },
                output,
            ));
        }
        config.offer_tls12 = versions.tls12;
        let legacy = versions.tls12.then(|| LegacyClient {
            server_name: config.server_name.clone(),
            roots: config.roots.clone(),
            now: config.now,
            random: config.random,
            ephemeral: config.p256,
            protocols: config.alpn.clone(),
            hello: Vec::new(),
        });
        let (engine, output) = tls13::Connection::client(config)?;
        let engine = Box::new(engine);
        let engine = match legacy {
            Some(mut legacy) => {
                legacy.hello = output.get(5..).ok_or(Error::Limit)?.to_vec();
                Engine::Offered {
                    engine,
                    legacy: Box::new(legacy),
                }
            }
            None => Engine::Tls13(engine),
        };
        Ok((Self { engine }, output))
    }

    /// Build a server waiting for a ClientHello.
    pub fn server(versions: Versions, config: tls13::ServerConfig) -> Result<Self> {
        let engine = match (versions.tls12, versions.tls13) {
            (false, false) => return Err(Error::Unsupported),
            (true, false) => Engine::Tls12(Box::new(legacy_server(config, false)?)),
            (false, true) => Engine::Tls13(Box::new(tls13::Connection::server(config)?)),
            (true, true) => {
                // Report a bad identity now rather than at the first byte.
                tls13::Connection::server(config.clone())?;
                Engine::Accepting(Box::new(config))
            }
        };
        Ok(Self { engine })
    }

    /// Choose the engine once the peer's hello is complete.
    fn select(&mut self, input: &[u8]) -> Result<()> {
        match &self.engine {
            Engine::Offered { engine, legacy } => {
                // A ServerHello without supported_versions comes from an older
                // server, unless its random carries the downgrade sentinel; the
                // TLS 1.3 engine receives that one and refuses it.
                let older = hello(input, 2)?.is_some_and(|body| {
                    supported_versions(&body, 2).is_none() && !has_downgrade_sentinel(&body)
                });
                let chosen = if older {
                    Engine::Tls12(Box::new(TlsConnection::client_after_hello(
                        tls12::ClientConfig {
                            server_name: legacy.server_name.clone(),
                            roots: legacy.roots.clone(),
                            now: legacy.now,
                            random: legacy.random,
                            ephemeral: legacy.ephemeral,
                        },
                        legacy.protocols.clone(),
                        &legacy.hello,
                    )?))
                } else {
                    Engine::Tls13(engine.clone())
                };
                self.engine = chosen;
            }
            Engine::Accepting(config) => {
                // Anything that is not a ClientHello goes to the TLS 1.3
                // engine to be refused.
                let modern = hello(input, 1)?.is_none_or(|body| {
                    supported_versions(&body, 1).is_some_and(|list| {
                        list.get(1..)
                            .is_some_and(|list| list.as_chunks::<2>().0.contains(&[3, 4]))
                    })
                });
                let config = (**config).clone();
                self.engine = if modern {
                    Engine::Tls13(Box::new(tls13::Connection::server(config)?))
                } else {
                    Engine::Tls12(Box::new(legacy_server(config, true)?))
                };
            }
            Engine::Tls12(_) | Engine::Tls13(_) => {}
        }
        Ok(())
    }

    pub fn handshake(&mut self, input: &[u8]) -> Result<HandshakeResult> {
        self.select(input)?;
        match &mut self.engine {
            Engine::Tls12(engine) => engine.handshake(input),
            Engine::Tls13(engine) => engine.handshake(input),
            Engine::Offered { .. } | Engine::Accepting(_) => Err(Error::InvalidState),
        }
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>> {
        match &mut self.engine {
            Engine::Tls12(engine) => engine.encrypt(plaintext),
            Engine::Tls13(engine) => engine.encrypt(plaintext),
            Engine::Offered { .. } | Engine::Accepting(_) => Err(Error::Closed),
        }
    }

    pub fn decrypt(&mut self, input: &[u8]) -> Result<Decrypted> {
        match &mut self.engine {
            Engine::Tls12(engine) => engine.decrypt(input).map(|record| Decrypted {
                consumed: record.consumed,
                plaintext: record.plaintext,
                closed: record.closed,
                post_handshake: false,
                output: Vec::new(),
            }),
            Engine::Tls13(engine) => engine.decrypt(input),
            Engine::Offered { .. } | Engine::Accepting(_) => Err(Error::Closed),
        }
    }

    pub fn close(&mut self) -> Result<Vec<u8>> {
        match &mut self.engine {
            Engine::Tls12(engine) => engine.close(),
            Engine::Tls13(engine) => engine.close(),
            Engine::Offered { .. } | Engine::Accepting(_) => Err(Error::Closed),
        }
    }

    /// Send a TLS 1.3 KeyUpdate. TLS 1.2 has no such message.
    pub fn update_keys(&mut self, request_peer: bool) -> Result<Vec<u8>> {
        match &mut self.engine {
            Engine::Tls13(engine) => engine.update_keys(request_peer),
            _ => Err(Error::Unsupported),
        }
    }

    /// The alert record reporting a TLS 1.3 failure, once.
    pub fn take_alert(&mut self) -> Option<Vec<u8>> {
        match &mut self.engine {
            Engine::Tls13(engine) => engine.take_alert(),
            _ => None,
        }
    }

    pub fn is_complete(&self) -> bool {
        match &self.engine {
            Engine::Tls12(engine) => engine.is_complete(),
            Engine::Tls13(engine) => engine.is_complete(),
            Engine::Offered { .. } | Engine::Accepting(_) => false,
        }
    }

    /// [`TLS12`] or [`TLS13`], once chosen.
    pub fn version(&self) -> Option<u16> {
        match &self.engine {
            Engine::Tls12(_) => Some(TLS12),
            Engine::Tls13(_) => Some(TLS13),
            Engine::Offered { .. } | Engine::Accepting(_) => None,
        }
    }

    pub fn cipher_suite(&self) -> Option<u16> {
        match &self.engine {
            Engine::Tls12(engine) => engine.cipher_suite(),
            Engine::Tls13(engine) => engine.cipher_suite(),
            Engine::Offered { .. } | Engine::Accepting(_) => None,
        }
    }

    /// The (EC)DHE group; TLS 1.2 uses P-256 only.
    pub fn group(&self) -> Option<u16> {
        match &self.engine {
            Engine::Tls12(engine) => engine.cipher_suite().map(|_| tls13::GROUP_SECP256R1),
            Engine::Tls13(engine) => engine.group(),
            Engine::Offered { .. } | Engine::Accepting(_) => None,
        }
    }

    pub fn alpn(&self) -> Option<&[u8]> {
        match &self.engine {
            Engine::Tls13(engine) => engine.alpn(),
            Engine::Tls12(engine) => engine.alpn(),
            _ => None,
        }
    }

    pub fn resumed(&self) -> bool {
        matches!(&self.engine, Engine::Tls13(engine) if engine.resumed())
    }

    pub fn take_session(&mut self) -> Option<Session> {
        match &mut self.engine {
            Engine::Tls13(engine) => engine.take_session(),
            _ => None,
        }
    }

    pub fn peer_certificate(&self) -> Option<&Certificate> {
        self.verified_peer_chain().first()
    }

    pub fn verified_peer_chain(&self) -> &[Certificate] {
        match &self.engine {
            Engine::Tls12(engine) => engine.verified_peer_chain(),
            Engine::Tls13(engine) => engine.verified_peer_chain(),
            Engine::Offered { .. } | Engine::Accepting(_) => &[],
        }
    }

    pub fn reject_verified_peer(&mut self) {
        match &mut self.engine {
            Engine::Tls12(engine) => engine.reject_verified_peer(),
            Engine::Tls13(engine) => engine.reject_verified_peer(),
            Engine::Offered { .. } | Engine::Accepting(_) => {}
        }
    }

    /// Bytes before the content in an application data record.
    pub fn header_len(&self) -> usize {
        match self.version() {
            Some(TLS12) => tls12::RECORD_HEADER,
            _ => tls13::RECORD_HEADER,
        }
    }

    /// Bytes after the content in an application data record.
    pub fn trailer_len(&self) -> usize {
        match self.version() {
            Some(TLS12) => tls12::RECORD_TRAILER,
            _ => tls13::RECORD_TRAILER,
        }
    }
}

/// The last eight octets of `random`, which follows `legacy_version`.
fn has_downgrade_sentinel(server_hello: &[u8]) -> bool {
    server_hello
        .get(26..34)
        .is_some_and(|tail| tail.starts_with(b"DOWNGRD") && tail[7] <= 1)
}
