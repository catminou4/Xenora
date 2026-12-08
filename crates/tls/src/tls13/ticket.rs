// SPDX-License-Identifier: GPL-3.0-or-later
//! Session tickets (RFC 8446 section 4.6.1) for 1-RTT resumption.
//!
//! A Xenora server keeps no session table: the ticket carries the state,
//! protected with XChaCha20-Poly1305 under the server's ticket key. The format
//! is private to Xenora; no other implementation is expected to read it.
use super::codec::{Reader, put8, put16, put24};
use super::{MAX_CERTIFICATES, Suite};
use crate::pk::HashAlgorithm;
use crate::x509::Certificate;
use crate::{Error, Result};
use xenora_cng::chacha;

const ASSOCIATED: &[u8] = b"xenora tls13 ticket v1";
/// RFC 8446 forbids lifetimes above seven days.
pub(super) const MAX_LIFETIME: u32 = 604_800;

/// What a client keeps from a NewSessionTicket in order to resume.
#[derive(Clone)]
pub struct Session {
    pub(super) server_name: String,
    pub(super) suite: Suite,
    pub(super) psk: Vec<u8>,
    pub(super) ticket: Vec<u8>,
    pub(super) age_add: u32,
    pub(super) lifetime: u32,
    pub(super) received_at: i64,
    pub(super) peer_chain: Vec<Certificate>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The pre-shared key and ticket are secrets.
        formatter
            .debug_struct("Session")
            .field("server_name", &self.server_name)
            .field("suite", &self.suite)
            .field("lifetime", &self.lifetime)
            .finish_non_exhaustive()
    }
}

impl Session {
    pub fn server_name(&self) -> &str {
        &self.server_name
    }

    /// Whether the ticket may still be offered at `now` (Unix seconds).
    pub fn usable_at(&self, now: i64) -> bool {
        now >= self.received_at && now - self.received_at < i64::from(self.lifetime)
    }

    /// A stable public identifier for this ticket.
    pub fn id(&self) -> [u8; 32] {
        let mut id = [0; 32];
        id.copy_from_slice(&HashAlgorithm::Sha256.digest(&self.ticket));
        id
    }

    pub(super) fn obfuscated_age(&self, now: i64) -> u32 {
        let milliseconds = now.saturating_sub(self.received_at).saturating_mul(1000);
        (milliseconds as u32).wrapping_add(self.age_add)
    }
}

/// The server-side state sealed inside a ticket.
pub(super) struct State {
    pub suite: Suite,
    pub issued_at: i64,
    pub lifetime: u32,
    pub server_name: Option<String>,
    pub psk: Vec<u8>,
    pub client_chain: Vec<Certificate>,
}

impl State {
    /// Seal the state. `nonce` must never repeat under one `key`.
    pub fn seal(&self, key: &[u8; 32], nonce: &[u8; 24]) -> Result<Vec<u8>> {
        let mut plain = self.suite.id().to_be_bytes().to_vec();
        plain.extend_from_slice(&self.issued_at.to_be_bytes());
        plain.extend_from_slice(&self.lifetime.to_be_bytes());
        put8(
            &mut plain,
            self.server_name.as_deref().unwrap_or("").as_bytes(),
        )?;
        put8(&mut plain, &self.psk)?;
        let mut chain = Vec::new();
        for certificate in &self.client_chain {
            put24(&mut chain, &certificate.der)?;
        }
        put16(&mut plain, &chain)?;
        let mut ticket = nonce.to_vec();
        ticket
            .extend(chacha::xseal(key, nonce, ASSOCIATED, &plain).map_err(|_| Error::InvalidKey)?);
        if ticket.len() > usize::from(u16::MAX) {
            return Err(Error::Limit);
        }
        Ok(ticket)
    }

    /// `None` for anything this key did not seal; such a ticket is ignored and
    /// the handshake continues without resumption.
    pub fn open(key: &[u8; 32], ticket: &[u8]) -> Option<Self> {
        let (nonce, sealed) = ticket.split_at_checked(24)?;
        let plain = chacha::xopen(key, nonce, ASSOCIATED, sealed).ok()?;
        Self::decode(&plain).ok()
    }

    fn decode(plain: &[u8]) -> Result<Self> {
        let mut reader = Reader(plain);
        let suite = Suite::from_id(reader.u16()?).ok_or(Error::Unsupported)?;
        let issued_at = i64::from_be_bytes(
            reader
                .take(8)?
                .try_into()
                .map_err(|_| Error::InvalidRecord)?,
        );
        let lifetime = reader.u32()?;
        let name = reader.vec8()?;
        let server_name = if name.is_empty() {
            None
        } else {
            Some(String::from_utf8(name.to_vec()).map_err(|_| Error::InvalidRecord)?)
        };
        let psk = reader.vec8()?.to_vec();
        let mut chain = Reader(reader.vec16()?);
        reader.end()?;
        let mut client_chain = Vec::new();
        while !chain.is_empty() {
            if client_chain.len() >= MAX_CERTIFICATES {
                return Err(Error::Limit);
            }
            client_chain.push(Certificate::parse(chain.vec24()?)?);
        }
        Ok(Self {
            suite,
            issued_at,
            lifetime,
            server_name,
            psk,
            client_chain,
        })
    }
}
