// SPDX-License-Identifier: GPL-3.0-or-later

//! The TCP transport of the WinHTTP loopback connection, plain or TLS.
//! `xenora_tls` owns authentication, key exchange and record protection.
//! Send and receive timeouts are measured on the session clock.

use super::session::{Origin, SessionState, TicketCache};
use super::{
    ERROR_WINHTTP_CONNECTION_ERROR, ServicesState, io_winhttp_error, websocket::WireTransport,
};
use crate::services::{Clock, com::host_entropy, crypt32};

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};
use xenora_tls::negotiate::Connection;
use xenora_tls::tls13::{self, ClientConfig, MAX_PLAINTEXT};
use xenora_tls::{Error, x509::Certificate};

pub(super) const ERROR_SECURE_FAILURE: u32 = 12175;
pub(super) const SECURE_FAILURE_STATUS: u32 = 0x0001_0000;
const INVALID_CERT: u32 = 0x02;
const INVALID_CA: u32 = 0x08;
const CERT_CN_INVALID: u32 = 0x10;
const CERT_DATE_INVALID: u32 = 0x20;
const CERT_WRONG_USAGE: u32 = 0x40;
const SECURITY_CHANNEL_ERROR: u32 = 0x8000_0000;
/// The bound on a whole handshake, whatever the guest's timeouts are.
const HANDSHAKE_CAP: Duration = Duration::from_secs(60);
/// How long one host wait may last before the session clock is read again.
const SLICE: Duration = Duration::from_millis(10);
/// The only application protocol this transport speaks (RFC 7301).
const ALPN_HTTP_1_1: &[u8] = b"http/1.1";

#[derive(Clone, Copy, Debug)]
pub(super) struct ConnectError {
    pub code: u32,
    pub failure: Option<u32>,
}

impl From<u32> for ConnectError {
    fn from(code: u32) -> Self {
        Self {
            code,
            failure: None,
        }
    }
}

impl From<Error> for ConnectError {
    fn from(error: Error) -> Self {
        let flag = match error {
            Error::UntrustedRoot => INVALID_CA,
            Error::CertificateExpired => CERT_DATE_INVALID,
            Error::WrongPrincipal => CERT_CN_INVALID,
            Error::InvalidUsage => CERT_WRONG_USAGE,
            Error::InvalidCertificate | Error::InvalidSignature => INVALID_CERT,
            _ => SECURITY_CHANNEL_ERROR,
        };
        Self {
            code: ERROR_SECURE_FAILURE,
            failure: Some(flag),
        }
    }
}

/// What the guest may query about a secure connection.
#[derive(Clone)]
pub(super) struct Peer {
    pub certificate: Certificate,
    /// Symmetric key length of the negotiated cipher suite.
    pub key_bits: u32,
}

struct Secure {
    connection: Connection,
    /// Where tickets received on this connection are kept.
    tickets: Arc<TicketCache>,
    origin: Origin,
    anchors: Vec<Vec<u8>>,
}

pub(super) struct Stream {
    socket: TcpStream,
    clock: Arc<dyn Clock>,
    read_timeout: Cell<Option<Duration>>,
    write_timeout: Cell<Option<Duration>>,
    tls: Option<Box<Secure>>,
    pending: io::Cursor<Vec<u8>>,
    closed: bool,
    failed: bool,
}

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stream")
            .field("socket", &self.socket)
            .field("secure", &self.tls.is_some())
            .finish()
    }
}

fn ticks(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos() / 100).unwrap_or(u64::MAX)
}

/// The session clock's performance count at which `timeout` expires.
fn deadline(clock: &dyn Clock, timeout: Option<Duration>) -> Option<u64> {
    timeout.map(|timeout| clock.performance_count().saturating_add(ticks(timeout)))
}

/// Repeat a socket operation until it does something or the session clock
/// passes `deadline`. The clock is advanced by the host time spent waiting, so
/// a deterministic clock expires after the same duration.
fn wait<T>(
    socket: &mut TcpStream,
    clock: &dyn Clock,
    deadline: Option<u64>,
    limit: fn(&TcpStream, Option<Duration>) -> io::Result<()>,
    mut operation: impl FnMut(&mut TcpStream) -> io::Result<T>,
) -> io::Result<T> {
    loop {
        let slice = match deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_sub(clock.performance_count());
                if remaining == 0 {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                Some(SLICE.min(Duration::from_nanos(remaining.saturating_mul(100))))
            }
            None => None,
        };
        limit(socket, slice)?;
        let started = Instant::now();
        match operation(socket) {
            Err(error)
                if deadline.is_some()
                    && matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
            {
                clock.advance_parallel(ticks(started.elapsed()));
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            other => return other,
        }
    }
}

fn read_some(
    socket: &mut TcpStream,
    clock: &dyn Clock,
    deadline: Option<u64>,
    output: &mut [u8],
) -> io::Result<usize> {
    wait(
        socket,
        clock,
        deadline,
        TcpStream::set_read_timeout,
        |socket| socket.read(output),
    )
}

fn write_some(
    socket: &mut TcpStream,
    clock: &dyn Clock,
    deadline: Option<u64>,
    input: &[u8],
) -> io::Result<usize> {
    wait(
        socket,
        clock,
        deadline,
        TcpStream::set_write_timeout,
        |socket| socket.write(input),
    )
}

fn read_exact_until(
    socket: &mut TcpStream,
    clock: &dyn Clock,
    deadline: Option<u64>,
    mut output: &mut [u8],
) -> io::Result<()> {
    while !output.is_empty() {
        match read_some(socket, clock, deadline, output)? {
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            count => output = &mut output[count..],
        }
    }
    Ok(())
}

fn write_all_until(
    socket: &mut TcpStream,
    clock: &dyn Clock,
    deadline: Option<u64>,
    mut input: &[u8],
) -> io::Result<()> {
    while !input.is_empty() {
        match write_some(socket, clock, deadline, input)? {
            0 => return Err(io::ErrorKind::WriteZero.into()),
            count => input = &input[count..],
        }
    }
    Ok(())
}

// RFC 8446 section 5.2 bounds a protected record; TLS 1.2 AES-GCM records of
// the admitted profile are smaller.
fn read_record(
    socket: &mut TcpStream,
    clock: &dyn Clock,
    deadline: Option<u64>,
) -> io::Result<Vec<u8>> {
    let mut header = [0; 5];
    read_exact_until(socket, clock, deadline, &mut header)?;
    if header[1] != 3 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let count = usize::from(u16::from_be_bytes([header[3], header[4]]));
    if count > MAX_PLAINTEXT + 256 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut wire = vec![0; 5 + count];
    wire[..5].copy_from_slice(&header);
    read_exact_until(socket, clock, deadline, &mut wire[5..])?;
    Ok(wire)
}

fn fresh<const N: usize>() -> Result<[u8; N], ConnectError> {
    let mut bytes = [0; N];
    if host_entropy(&mut bytes) {
        Ok(bytes)
    } else {
        Err(ERROR_WINHTTP_CONNECTION_ERROR.into())
    }
}

impl Stream {
    pub(super) fn plain(socket: TcpStream, clock: Arc<dyn Clock>) -> Self {
        Self {
            socket,
            clock,
            read_timeout: Cell::new(None),
            write_timeout: Cell::new(None),
            tls: None,
            pending: io::Cursor::new(Vec::new()),
            closed: false,
            failed: false,
        }
    }

    /// Run the handshake over a plain stream whose timeouts are already set.
    pub(super) fn secure(
        mut self,
        state: &ServicesState,
        session: &SessionState,
        origin: Origin,
        name: &str,
    ) -> Result<Self, ConnectError> {
        let roots = crypt32::trusted_roots(state, 0)?;
        let anchors: Vec<_> = roots.iter().map(|root| root.der.clone()).collect();
        let now = crypt32::session_unix_time(state)?;
        // Reject invalid scalars using the existing engine's P-256 admission.
        let mut p256 = None;
        for _ in 0..8 {
            let scalar = fresh()?;
            if xenora_tls::pk::p256_public(&scalar).is_ok() {
                p256 = Some(scalar);
                break;
            }
        }
        // An IPv6 URI literal is bracketed, but the X.509 IP SAN is binary.
        let name = name
            .strip_prefix('[')
            .and_then(|name| name.strip_suffix(']'))
            .unwrap_or(name);
        let mut config = ClientConfig::new(
            name,
            roots,
            now,
            fresh()?,
            fresh()?,
            p256.ok_or(ERROR_WINHTTP_CONNECTION_ERROR)?,
        );
        config.alpn = vec![ALPN_HTTP_1_1.to_vec()];
        let versions = session.versions();
        if versions.tls13 {
            config.session = session.tickets.take(&origin, &anchors, now);
        }
        let (mut connection, hello) = Connection::client(versions, config)?;
        let deadline = deadline(
            &*self.clock,
            Some(
                self.read_timeout
                    .get()
                    .unwrap_or(HANDSHAKE_CAP)
                    .min(self.write_timeout.get().unwrap_or(HANDSHAKE_CAP))
                    .min(HANDSHAKE_CAP),
            ),
        );
        write_all_until(&mut self.socket, &*self.clock, deadline, &hello)
            .map_err(io_winhttp_error)?;
        let mut input = Vec::new();
        // Bound even a peer that sends indefinitely fragmented handshake data.
        for _ in 0..4096 {
            let wire = read_record(&mut self.socket, &*self.clock, deadline).map_err(|error| {
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                ) {
                    ConnectError::from(Error::InvalidRecord)
                } else {
                    ConnectError::from(io_winhttp_error(error))
                }
            })?;
            input.extend(wire);
            let result = match connection.handshake(&input) {
                Err(Error::IncompleteMessage) => continue,
                Err(error) => {
                    if let Some(alert) = connection.take_alert() {
                        // Best effort: the failure is already being reported.
                        let _ = write_all_until(&mut self.socket, &*self.clock, deadline, &alert);
                    }
                    return Err(error.into());
                }
                Ok(result) => result,
            };
            input.drain(..result.consumed);
            if crypt32::is_distrusted(state, connection.verified_peer_chain()) {
                connection.reject_verified_peer();
                return Err(Error::InvalidCertificate.into());
            }
            write_all_until(&mut self.socket, &*self.clock, deadline, &result.output)
                .map_err(io_winhttp_error)?;
            if result.complete {
                self.tls = Some(Box::new(Secure {
                    connection,
                    tickets: Arc::clone(&session.tickets),
                    origin,
                    anchors,
                }));
                return Ok(self);
            }
        }
        Err(Error::Limit.into())
    }

    pub(super) fn peer(&self) -> Option<Peer> {
        let connection = &self.tls.as_ref()?.connection;
        let key_bits = match connection.cipher_suite()? {
            tls13::TLS_AES_256_GCM_SHA384 | tls13::TLS_CHACHA20_POLY1305_SHA256 => 256,
            // TLS_AES_128_GCM_SHA256 and the TLS 1.2 AES-128-GCM suites.
            _ => 128,
        };
        Some(Peer {
            certificate: connection.peer_certificate()?.clone(),
            key_bits,
        })
    }

    pub(super) fn set_read_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        self.read_timeout.set(value);
        Ok(())
    }

    pub(super) fn set_write_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        self.write_timeout.set(value);
        Ok(())
    }

    /// Whether an idle connection can carry another request: the peer has not
    /// closed it and no unsolicited plaintext is waiting.
    pub(super) fn reusable(&self) -> bool {
        if self.failed
            || self.closed
            || self.pending()
            || self.socket.set_nonblocking(true).is_err()
        {
            return false;
        }
        let peeked = self.socket.peek(&mut [0]);
        if self.socket.set_nonblocking(false).is_err() {
            return false;
        }
        match peeked {
            Ok(0) => false,
            // TLS may carry a NewSessionTicket or KeyUpdate between requests.
            Ok(_) => self.tls.is_some(),
            Err(error) => error.kind() == io::ErrorKind::WouldBlock,
        }
    }

    /// RFC 8446 section 6.1 requires a close_notify before shutting down an
    /// authenticated connection's write side. Teardown cannot wait without
    /// limit for a peer to drain its receive buffer: attempt the short alert
    /// within the configured send timeout and a 100 ms maximum. The engine
    /// prevents a second alert after close has been issued.
    fn close_notify(&mut self) {
        if self.failed {
            return;
        }
        let Some(tls) = self.tls.as_mut() else { return };
        let Ok(record) = tls.connection.close() else {
            return;
        };
        let cap = Duration::from_millis(100);
        let timeout = self.write_timeout.get().unwrap_or(cap).min(cap);
        let deadline = deadline(&*self.clock, Some(timeout));
        let _ = write_all_until(&mut self.socket, &*self.clock, deadline, &record);
    }

    /// Whether the trust that admitted this connection still holds.
    pub(super) fn trusted(&self, state: &ServicesState) -> bool {
        let Some(tls) = &self.tls else { return true };
        crypt32::trusted_roots(state, 0)
            .is_ok_and(|roots| roots.iter().map(|root| &root.der).eq(&tls.anchors))
            && !crypt32::is_distrusted(state, tls.connection.verified_peer_chain())
    }

    fn pending(&self) -> bool {
        self.pending.position() < self.pending.get_ref().len() as u64
    }

    /// Whether data or the end of the stream can be read within `limit`.
    /// Waiting this way never leaves part of a TLS record behind.
    pub(super) fn poll(&mut self, limit: Duration) -> io::Result<bool> {
        let until = deadline(&*self.clock, Some(limit));
        for _ in 0..64 {
            if self.pending() || self.closed || self.failed {
                return Ok(true);
            }
            match wait(
                &mut self.socket,
                &*self.clock,
                until,
                TcpStream::set_read_timeout,
                |socket| socket.peek(&mut [0]),
            ) {
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    return Ok(false);
                }
                Err(error) => return Err(error),
            }
            if self.tls.is_none() {
                return Ok(true);
            }
            // The record may hold only a ticket or a KeyUpdate.
            let record_deadline = deadline(&*self.clock, self.read_timeout.get());
            self.receive_record(record_deadline)?;
        }
        Ok(false)
    }

    /// Process one TLS record: post-handshake messages are handled here and
    /// application data becomes pending.
    fn receive_record(&mut self, deadline: Option<u64>) -> io::Result<()> {
        let result = (|| {
            let wire = read_record(&mut self.socket, &*self.clock, deadline)?;
            let tls = self.tls.as_mut().ok_or(io::ErrorKind::NotConnected)?;
            let record = match tls.connection.decrypt(&wire) {
                Ok(record) => record,
                Err(error) => {
                    if let Some(alert) = tls.connection.take_alert() {
                        // Best effort: the failure is already being reported.
                        let _ = write_all_until(&mut self.socket, &*self.clock, deadline, &alert);
                    }
                    return Err(io::Error::other(error));
                }
            };
            if record.post_handshake {
                // A requested KeyUpdate must precede any further data.
                write_all_until(&mut self.socket, &*self.clock, deadline, &record.output)?;
                if let Some(session) = tls.connection.take_session() {
                    tls.tickets.put(&tls.origin, &tls.anchors, session);
                }
            }
            Ok((record.plaintext, record.closed))
        })();
        match result {
            Ok((_, true)) => {
                // A verified peer close_notify is EOF. Respond with our own
                // alert and close both TCP directions; bare TCP EOF is an
                // error.
                self.closed = true;
                self.close_notify();
                let _ = self.socket.shutdown(Shutdown::Both);
                Ok(())
            }
            Ok((plaintext, false)) => {
                if !plaintext.is_empty() {
                    self.pending = io::Cursor::new(plaintext);
                }
                Ok(())
            }
            Err(error) => {
                self.failed = true;
                Err(error)
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.close_notify();
    }
}

impl WireTransport for Stream {
    fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.socket.peer_addr()
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }
    fn set_read_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        self.set_read_timeout(value)
    }
    fn set_write_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        self.set_write_timeout(value)
    }

    fn shutdown(&mut self, how: Shutdown) -> io::Result<()> {
        self.close_notify();
        self.socket.shutdown(how)
    }

    fn fill_mask(bytes: &mut [u8; 4]) -> io::Result<()> {
        if host_entropy(bytes) {
            Ok(())
        } else {
            Err(io::Error::other("host entropy unavailable"))
        }
    }
}

impl Read for Stream {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.tls.is_none() {
            let deadline = deadline(&*self.clock, self.read_timeout.get());
            return read_some(&mut self.socket, &*self.clock, deadline, output);
        }
        if self.failed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if output.is_empty() {
            return Ok(0);
        }
        let deadline = deadline(&*self.clock, self.read_timeout.get());
        for _ in 0..4096 {
            if self.pending() {
                return self.pending.read(output);
            }
            if self.closed {
                return Ok(0);
            }
            self.receive_record(deadline)?;
        }
        self.failed = true;
        Err(io::ErrorKind::InvalidData.into())
    }
}

impl Write for Stream {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let deadline = deadline(&*self.clock, self.write_timeout.get());
        let Some(tls) = self.tls.as_mut() else {
            return write_some(&mut self.socket, &*self.clock, deadline, input);
        };
        if self.failed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if input.is_empty() {
            return Ok(0);
        }
        let count = input.len().min(MAX_PLAINTEXT);
        let result = (|| {
            let wire = tls
                .connection
                .encrypt(&input[..count])
                .map_err(io::Error::other)?;
            write_all_until(&mut self.socket, &*self.clock, deadline, &wire)?;
            Ok(count)
        })();
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

pub(super) const CERTIFICATE_INFO_SIZE: usize = 64;

/// Publishes the Win64 WINHTTP_CERTIFICATE_INFO. Strings are fixed local
/// allocations, equivalent to LocalAlloc(LMEM_FIXED), and each is separately
/// releasable by LocalFree. The bounded X.509 API exposes common names; fuller
/// formatted distinguished names are not available in this profile. Microsoft
/// Learn documents the three algorithm-name pointers as always NULL and
/// dwKeySize in bytes.
pub(super) fn write_certificate_info(
    memory: &mut crate::memory::GuestMemory,
    address: u64,
    peer: &Peer,
) -> Result<(), u32> {
    use super::{ERROR_INVALID_PARAMETER, ERROR_OUTOFMEMORY};
    use crate::memory::PROCESS_HEAP;
    let cert = &peer.certificate;
    let filetime = |time: i64| {
        u64::try_from(i128::from(time) * 10_000_000 + 116_444_736_000_000_000)
            .map_err(|_| ERROR_INVALID_PARAMETER)
    };
    if !memory.can_write(address, CERTIFICATE_INFO_SIZE) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let expiry = filetime(cert.not_after)?;
    let start = filetime(cert.not_before)?;
    let issuer =
        xenora_tls::x509::name_common_name(&cert.issuer).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let mut record = [0u8; CERTIFICATE_INFO_SIZE];
    record[..8].copy_from_slice(&expiry.to_le_bytes());
    record[8..16].copy_from_slice(&start.to_le_bytes());
    record[56..60].copy_from_slice(&(peer.key_bits / 8).to_le_bytes());
    let fields = [(16, cert.common_name.as_deref()), (24, issuer.as_deref())];
    let mut allocated = Vec::new();
    let result = (|| {
        for (offset, text) in fields {
            let Some(text) = text else { continue };
            let bytes: Vec<_> = text
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            let pointer = memory
                .map_heap_allocation(PROCESS_HEAP, bytes.len())
                .map_err(|_| ERROR_OUTOFMEMORY)?;
            allocated.push(pointer);
            memory
                .write_bytes(pointer, &bytes)
                .map_err(|_| ERROR_OUTOFMEMORY)?;
            record[offset..offset + 8].copy_from_slice(&pointer.to_le_bytes());
        }
        memory
            .write_bytes(address, &record)
            .map_err(|_| ERROR_INVALID_PARAMETER)
    })();
    if result.is_err() {
        for pointer in allocated {
            memory.release_heap_allocation(PROCESS_HEAP, pointer);
        }
    }
    result
}
