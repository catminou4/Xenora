// SPDX-License-Identifier: GPL-3.0-or-later

//! TLS 1.2 record transport for the existing WinHTTP loopback connection.
//! The TLS engine owns all authentication, key exchange and record protection.

use super::{
    ERROR_WINHTTP_CONNECTION_ERROR, ServicesState, io_winhttp_error, websocket::WireTransport,
};
use crate::services::{com::host_entropy, crypt32};

use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::time::{Duration, Instant};
use xenora_tls::tls12::{ClientConfig, MAX_PLAINTEXT, TlsConnection};
use xenora_tls::{Error, x509::Certificate};

pub(super) const ERROR_SECURE_FAILURE: u32 = 12175;
pub(super) const SECURE_FAILURE_STATUS: u32 = 0x0001_0000;
const INVALID_CERT: u32 = 0x02;
const INVALID_CA: u32 = 0x08;
const CERT_CN_INVALID: u32 = 0x10;
const CERT_DATE_INVALID: u32 = 0x20;
const CERT_WRONG_USAGE: u32 = 0x40;
const SECURITY_CHANNEL_ERROR: u32 = 0x8000_0000;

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

pub(super) struct Stream {
    socket: TcpStream,
    tls: Option<Box<TlsConnection>>,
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

// A TLS read may need several TCP reads. Preserve the caller's deadline
// across all fragments rather than restarting the timeout when bytes arrive.
fn remaining(deadline: Option<Instant>) -> io::Result<Option<Duration>> {
    deadline
        .map(|until| {
            until
                .checked_duration_since(Instant::now())
                .filter(|duration| !duration.is_zero())
                .ok_or(io::ErrorKind::TimedOut.into())
        })
        .transpose()
}

fn read_exact_until(
    socket: &mut TcpStream,
    mut output: &mut [u8],
    deadline: Option<Instant>,
) -> io::Result<()> {
    while !output.is_empty() {
        socket.set_read_timeout(remaining(deadline)?)?;
        match socket.read(output) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => output = &mut output[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn write_all_until(
    socket: &mut TcpStream,
    mut input: &[u8],
    deadline: Option<Instant>,
) -> io::Result<()> {
    while !input.is_empty() {
        socket.set_write_timeout(remaining(deadline)?)?;
        match socket.write(input) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => input = &input[count..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

// TLS record header length and maximum ciphertext are from RFC 5246
// and the admitted AES-128-GCM profile (RFC 5288).
fn read_record(socket: &mut TcpStream, deadline: Option<Instant>) -> io::Result<Vec<u8>> {
    let mut header = [0; 5];
    read_exact_until(socket, &mut header, deadline)?;
    if header[1..3] != [3, 3] {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let count = usize::from(u16::from_be_bytes([header[3], header[4]]));
    if count > MAX_PLAINTEXT + 24 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut wire = vec![0; 5 + count];
    wire[..5].copy_from_slice(&header);
    read_exact_until(socket, &mut wire[5..], deadline)?;
    Ok(wire)
}

impl Stream {
    pub(super) fn plain(socket: TcpStream) -> Self {
        Self {
            socket,
            tls: None,
            pending: io::Cursor::new(Vec::new()),
            closed: false,
            failed: false,
        }
    }

    pub(super) fn secure(
        socket: TcpStream,
        state: &ServicesState,
        name: &str,
    ) -> Result<Self, ConnectError> {
        let mut stream = Self::plain(socket);
        let roots = crypt32::trusted_roots(state, 0)?;
        let now = crypt32::session_unix_time(state)?;
        let mut random = [0; 32];
        let mut ephemeral = [0; 32];
        if !host_entropy(&mut random) {
            return Err(ERROR_WINHTTP_CONNECTION_ERROR.into());
        }
        // Reject invalid scalars using the existing engine's P-256 admission.
        let mut client = None;
        for _ in 0..8 {
            if !host_entropy(&mut ephemeral) {
                return Err(ERROR_WINHTTP_CONNECTION_ERROR.into());
            }
            if xenora_tls::pk::p256_public(&ephemeral).is_ok() {
                client = Some(ephemeral);
                break;
            }
        }
        // An IPv6 URI literal is bracketed, but the X.509 IP SAN is binary.
        let name = name
            .strip_prefix('[')
            .and_then(|name| name.strip_suffix(']'))
            .unwrap_or(name);
        let (mut tls, hello) = TlsConnection::client(ClientConfig {
            server_name: name.to_owned(),
            roots,
            now,
            random,
            ephemeral: client.ok_or(ERROR_WINHTTP_CONNECTION_ERROR)?,
        })?;
        let read_timeout = stream.socket.read_timeout().map_err(io_winhttp_error)?;
        let write_timeout = stream.socket.write_timeout().map_err(io_winhttp_error)?;
        // The whole handshake is bounded. Even an infinite guest timeout
        // cannot leave a secure-channel negotiation running without a limit.
        let cap = Duration::from_secs(60);
        let deadline = Some(
            Instant::now()
                + read_timeout
                    .unwrap_or(cap)
                    .min(write_timeout.unwrap_or(cap))
                    .min(cap),
        );
        write_all_until(&mut stream.socket, &hello, deadline).map_err(io_winhttp_error)?;
        // Bound even a peer that sends indefinitely fragmented handshake data.
        for _ in 0..4096 {
            let wire = read_record(&mut stream.socket, deadline).map_err(|error| {
                if matches!(
                    error.kind(),
                    io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof
                ) {
                    ConnectError::from(Error::InvalidRecord)
                } else {
                    ConnectError::from(io_winhttp_error(error))
                }
            })?;
            let result = tls.handshake(&wire)?;
            if crypt32::is_distrusted(state, tls.verified_peer_chain()) {
                tls.reject_verified_peer();
                return Err(Error::InvalidCertificate.into());
            }
            write_all_until(&mut stream.socket, &result.output, deadline)
                .map_err(io_winhttp_error)?;
            if result.complete {
                stream
                    .socket
                    .set_read_timeout(read_timeout)
                    .map_err(io_winhttp_error)?;
                stream
                    .socket
                    .set_write_timeout(write_timeout)
                    .map_err(io_winhttp_error)?;
                stream.tls = Some(Box::new(tls));
                return Ok(stream);
            }
        }
        Err(Error::Limit.into())
    }

    pub(super) fn peer_certificate(&self) -> Option<&Certificate> {
        self.tls.as_ref()?.peer_certificate()
    }

    pub(super) fn set_read_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        self.socket.set_read_timeout(value)
    }

    pub(super) fn set_write_timeout(&self, value: Option<Duration>) -> io::Result<()> {
        self.socket.set_write_timeout(value)
    }

    /// RFC 5246 section 7.2.1 requires a close_notify before shutting down an
    /// authenticated connection's write side. Teardown cannot wait without
    /// limit for a peer to drain its receive buffer: attempt the short alert
    /// within the configured send timeout and a 100 ms maximum. The engine
    /// prevents a second alert after close has been issued.
    fn close_notify(&mut self) {
        if self.failed {
            return;
        }
        let Some(tls) = self.tls.as_mut() else { return };
        let Ok(record) = tls.close() else { return };
        let cap = Duration::from_millis(100);
        let timeout = self
            .socket
            .write_timeout()
            .ok()
            .flatten()
            .unwrap_or(cap)
            .min(cap);
        let deadline = Some(Instant::now() + timeout);
        let _ = write_all_until(&mut self.socket, &record, deadline);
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
        let Some(tls) = self.tls.as_mut() else {
            return self.socket.read(output);
        };
        if self.failed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if output.is_empty() || self.closed {
            return Ok(0);
        }
        let timeout = self.socket.read_timeout()?;
        let deadline = timeout.map(|value| Instant::now() + value);
        let result = (|| {
            for _ in 0..4096 {
                let count = self.pending.read(output)?;
                if count != 0 {
                    return Ok(count);
                }
                let wire = read_record(&mut self.socket, deadline)?;
                let result = tls.decrypt(&wire).map_err(io::Error::other)?;
                if result.closed {
                    self.closed = true;
                    return Ok(0);
                }
                self.pending = io::Cursor::new(result.plaintext);
            }
            Err(io::ErrorKind::InvalidData.into())
        })();
        if result.is_err() {
            self.failed = true;
        }
        self.socket.set_read_timeout(timeout)?;
        if self.closed {
            // A verified peer close_notify is EOF. Respond with our own alert
            // and close both TCP directions; bare TCP EOF remains an error.
            self.close_notify();
            let _ = self.socket.shutdown(Shutdown::Both);
        }
        result
    }
}

impl Write for Stream {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        let Some(tls) = self.tls.as_mut() else {
            return self.socket.write(input);
        };
        if self.failed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if input.is_empty() {
            return Ok(0);
        }
        let count = input.len().min(MAX_PLAINTEXT);
        let timeout = self.socket.write_timeout()?;
        let deadline = timeout.map(|value| Instant::now() + value);
        let result = (|| {
            let wire = tls.encrypt(&input[..count]).map_err(io::Error::other)?;
            write_all_until(&mut self.socket, &wire, deadline)?;
            Ok(count)
        })();
        if result.is_err() {
            self.failed = true;
        }
        self.socket.set_write_timeout(timeout)?;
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
    cert: &Certificate,
) -> Result<(), u32> {
    use super::{ERROR_INVALID_PARAMETER, ERROR_OUTOFMEMORY};
    use crate::memory::PROCESS_HEAP;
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
    record[56..60].copy_from_slice(&16u32.to_le_bytes());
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
