// SPDX-License-Identifier: GPL-3.0-or-later

//! State shared by a session handle and every handle derived from it: the TLS
//! protocol selection, the decompression default, cookies, TLS session
//! tickets and idle keep-alive connections.

use super::cookies::CookieJar;
use super::tls::Stream;
use std::io::BufReader;
use std::sync::{Arc, Mutex};
use xenora_tls::negotiate::Versions;
use xenora_tls::tls13::Session;

// WINHTTP_FLAG_SECURE_PROTOCOL_* values (Microsoft Learn, "Option Flags").
const SSL2: u32 = 0x0000_0008;
const SSL3: u32 = 0x0000_0020;
const TLS1_0: u32 = 0x0000_0080;
const TLS1_1: u32 = 0x0000_0200;
const TLS1_2: u32 = 0x0000_0800;
const TLS1_3: u32 = 0x0000_2000;
/// Windows 11 enables TLS 1.2 and 1.3 by default.
const DEFAULT_PROTOCOLS: u32 = TLS1_2 | TLS1_3;

const MAX_IDLE: usize = 8;
const MAX_TICKETS: usize = 32;

/// The scheme, host and port that a connection or ticket belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Origin {
    server: String,
    port: u16,
    secure: bool,
}

impl Origin {
    pub(super) fn new(server: &str, port: u16, secure: bool) -> Self {
        Self {
            server: server.to_ascii_lowercase(),
            port,
            secure,
        }
    }
}

struct Ticket {
    origin: Origin,
    /// The trust anchors that admitted the original certificate chain.
    anchors: Vec<Vec<u8>>,
    session: Session,
}

/// One TLS session ticket per origin. A ticket is offered once, and only while
/// the trust anchors are unchanged.
#[derive(Default)]
pub(super) struct TicketCache(Mutex<Vec<Ticket>>);

impl TicketCache {
    pub(super) fn put(&self, origin: &Origin, anchors: &[Vec<u8>], session: Session) {
        let mut tickets = self.0.lock().expect("WinHTTP tickets");
        tickets.retain(|ticket| ticket.origin != *origin);
        if tickets.len() >= MAX_TICKETS {
            tickets.remove(0);
        }
        tickets.push(Ticket {
            origin: origin.clone(),
            anchors: anchors.to_vec(),
            session,
        });
    }

    pub(super) fn take(&self, origin: &Origin, anchors: &[Vec<u8>], now: i64) -> Option<Session> {
        let mut tickets = self.0.lock().expect("WinHTTP tickets");
        let index = tickets.iter().position(|ticket| ticket.origin == *origin)?;
        let ticket = tickets.remove(index);
        (ticket.anchors == anchors && ticket.session.usable_at(now)).then_some(ticket.session)
    }
}

pub(super) struct SessionState {
    pub(super) cookies: Mutex<CookieJar>,
    pub(super) tickets: Arc<TicketCache>,
    protocols: Mutex<u32>,
    /// `WINHTTP_OPTION_DECOMPRESSION` flags that new requests start with.
    decompression: Mutex<u32>,
    idle: Mutex<Vec<(Origin, BufReader<Stream>)>>,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            cookies: Mutex::default(),
            tickets: Arc::default(),
            protocols: Mutex::new(DEFAULT_PROTOCOLS),
            decompression: Mutex::new(0),
            idle: Mutex::default(),
        }
    }
}

impl SessionState {
    /// The `WINHTTP_OPTION_SECURE_PROTOCOLS` value.
    pub(super) fn protocols(&self) -> u32 {
        *self.protocols.lock().expect("WinHTTP protocols")
    }

    /// Accept documented protocol bits that include a version this transport
    /// speaks. Older versions in the mask are never negotiated.
    pub(super) fn set_protocols(&self, value: u32) -> bool {
        if value & !(SSL2 | SSL3 | TLS1_0 | TLS1_1 | TLS1_2 | TLS1_3) != 0
            || value & (TLS1_2 | TLS1_3) == 0
        {
            return false;
        }
        *self.protocols.lock().expect("WinHTTP protocols") = value;
        // Connections made under the previous selection are not reused.
        self.idle.lock().expect("WinHTTP idle connections").clear();
        true
    }

    pub(super) fn versions(&self) -> Versions {
        let protocols = self.protocols();
        Versions {
            tls12: protocols & TLS1_2 != 0,
            tls13: protocols & TLS1_3 != 0,
        }
    }

    pub(super) fn decompression(&self) -> u32 {
        *self.decompression.lock().expect("WinHTTP decompression")
    }

    pub(super) fn set_decompression(&self, flags: u32) {
        *self.decompression.lock().expect("WinHTTP decompression") = flags;
    }

    /// An idle connection to `origin` that the peer has kept open.
    pub(super) fn take_idle(&self, origin: &Origin) -> Option<BufReader<Stream>> {
        let mut idle = self.idle.lock().expect("WinHTTP idle connections");
        while let Some(index) = idle.iter().rposition(|(held, _)| held == origin) {
            let (_, reader) = idle.remove(index);
            if reader.get_ref().reusable() {
                return Some(reader);
            }
        }
        None
    }

    /// Keep a connection whose last response was consumed completely.
    pub(super) fn put_idle(&self, origin: Origin, reader: BufReader<Stream>) {
        if !reader.buffer().is_empty() {
            return;
        }
        let mut idle = self.idle.lock().expect("WinHTTP idle connections");
        if idle.len() >= MAX_IDLE {
            idle.remove(0);
        }
        idle.push((origin, reader));
    }
}
