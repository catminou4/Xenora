// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded synchronous RFC 6455 client framing over
//! an upgraded loopback HTTP or TLS transport. The caller owns the HTTP upgrade request,
//! fresh client nonce and bounded response-head parsing. This module validates
//! the handoff, fragmented messages in both directions and interleaved control
//! frames. Extensions and subprotocols are refused.

use sha1::{Digest, Sha1};
use std::io::{self, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr};
use std::time::{Duration, Instant};

pub(super) const MAX_MESSAGE_BYTES: usize = 1024 * 1024;
const MAX_HEADER_COUNT: usize = 256;
const MAX_HEADER_BYTES: usize = 64 * 1024;
pub(super) const MAX_TIMEOUT: Duration = Duration::from_secs(30);
const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const ACCEPT_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

#[derive(Debug)]
pub(super) enum Error {
    InvalidUpgrade,
    InvalidTimeout,
    NonLoopback,
    InvalidClose,
    MessageTooLarge,
    Protocol,
    Unsupported,
    InvalidUtf8,
    /// A send that changes the type of the fragmented message in progress.
    InvalidFragment,
    Timeout,
    Closed,
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Self::Timeout,
            _ => Self::Io(error),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Message {
    Text(String),
    Binary(Vec<u8>),
    /// One frame of a fragmented message. A UTF-8 sequence may be split
    /// between frames; the message as a whole has been checked up to here.
    Fragment {
        text: bool,
        bytes: Vec<u8>,
        last: bool,
    },
    Close {
        code: Option<u16>,
        reason: String,
    },
}

/// A fragmented message in progress, in either direction.
#[derive(Clone, Debug)]
struct Fragmented {
    text: bool,
    total: usize,
    /// The start of a UTF-8 sequence that continues in the next frame.
    tail: Vec<u8>,
}

impl Fragmented {
    fn new(text: bool) -> Self {
        Self {
            text,
            total: 0,
            tail: Vec::new(),
        }
    }

    /// Account for one more frame of the message.
    fn admit(&mut self, part: &[u8], last: bool) -> Result<(), Error> {
        self.total = self.total.saturating_add(part.len());
        if self.total > MAX_MESSAGE_BYTES {
            return Err(Error::MessageTooLarge);
        }
        if !self.text {
            return Ok(());
        }
        let mut joined = std::mem::take(&mut self.tail);
        joined.extend_from_slice(part);
        match std::str::from_utf8(&joined) {
            Ok(_) => Ok(()),
            // RFC 6455 section 8.1: only a truncated sequence may continue.
            Err(error) if error.error_len().is_none() && !last => {
                self.tail = joined.split_off(error.valid_up_to());
                Ok(())
            }
            Err(_) => Err(Error::InvalidUtf8),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum State {
    Open,
    CloseSent,
    CloseReceived,
    Closed,
}

/// Stream controls shared by the secure transport and the independent TCP
/// loopback fixture. Application bytes always pass through Read and Write.
pub(super) trait WireTransport: Read + Write {
    fn peer_addr(&self) -> io::Result<SocketAddr>;
    fn local_addr(&self) -> io::Result<SocketAddr>;
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    fn shutdown(&mut self, how: Shutdown) -> io::Result<()>;
    fn fill_mask(bytes: &mut [u8; 4]) -> io::Result<()>;
}

#[derive(Debug)]
pub(super) struct WebSocket<S> {
    reader: Option<BufReader<S>>,
    pub(super) timeout: Duration,
    pub(super) send_timeout: Duration,
    pub(super) state: State,
    pub(super) auto_reply_close: bool,
    receiving: Option<Fragmented>,
    sending: Option<Fragmented>,
}

impl<S: WireTransport> WebSocket<S> {
    pub(super) fn from_upgrade(
        reader: BufReader<S>,
        status: u16,
        headers: &[(&str, &str)],
        request_key: &str,
        timeout: Duration,
    ) -> Result<Self, Error> {
        if timeout.is_zero() || timeout > MAX_TIMEOUT {
            return Err(Error::InvalidTimeout);
        }
        if !reader.get_ref().peer_addr()?.ip().is_loopback()
            || !reader.get_ref().local_addr()?.ip().is_loopback()
        {
            return Err(Error::NonLoopback);
        }
        if headers.len() > MAX_HEADER_COUNT
            || headers
                .iter()
                .try_fold(0usize, |total, (name, value)| {
                    total.checked_add(name.len())?.checked_add(value.len())
                })
                .is_none_or(|total| total > MAX_HEADER_BYTES)
        {
            return Err(Error::InvalidUpgrade);
        }
        // RFC 6455 sections 4.1 and 4.2.2. The key encodes exactly 16 bytes:
        // 22 alphabet characters followed by two padding characters. The final
        // alphabet character has four zero padding bits.
        let key = request_key.as_bytes();
        if key.len() != 24
            || &key[22..] != b"=="
            || !key[..22].iter().all(|byte| BASE64.contains(byte))
            || !b"AQgw".contains(&key[21])
        {
            return Err(Error::InvalidUpgrade);
        }

        let mut hash = Sha1::new();
        hash.update(request_key);
        hash.update(ACCEPT_GUID);
        let expected = base64_encode(&hash.finalize());
        let mut upgrades = headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("Upgrade"));
        let upgrade_matches = upgrades
            .next()
            .is_some_and(|(_, value)| trim_ows(value).eq_ignore_ascii_case("websocket"))
            && upgrades.next().is_none();
        let mut accepts = headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("Sec-WebSocket-Accept"));
        let accept_matches = accepts
            .next()
            .is_some_and(|(_, value)| trim_ows(value) == expected)
            && accepts.next().is_none();
        if status != 101
            || !upgrade_matches
            || !has_token(headers, "Connection", "Upgrade")
            || !accept_matches
        {
            return Err(Error::InvalidUpgrade);
        }
        if headers.iter().any(|(name, _)| {
            name.eq_ignore_ascii_case("Sec-WebSocket-Extensions")
                || name.eq_ignore_ascii_case("Sec-WebSocket-Protocol")
        }) {
            return Err(Error::Unsupported);
        }

        // Preserve any frame bytes already read while parsing the response head.
        Ok(Self {
            reader: Some(reader),
            timeout,
            send_timeout: timeout,
            state: State::Open,
            auto_reply_close: true,
            receiving: None,
            sending: None,
        })
    }

    #[cfg(test)]
    pub(super) fn send_text(&mut self, text: &str) -> Result<(), Error> {
        self.send_data(true, text.as_bytes(), true)
    }

    #[cfg(test)]
    pub(super) fn send_binary(&mut self, payload: &[u8]) -> Result<(), Error> {
        self.send_data(false, payload, true)
    }

    /// Send a whole message, or with `last` false one fragment of it. The
    /// next sends of the same type continue the message until one is `last`.
    /// A refused payload sends nothing and leaves the connection usable.
    pub(super) fn send_data(
        &mut self,
        text: bool,
        payload: &[u8],
        last: bool,
    ) -> Result<(), Error> {
        if self.state != State::Open {
            return Err(Error::Closed);
        }
        let (opcode, mut message) = match &self.sending {
            Some(message) if message.text != text => return Err(Error::InvalidFragment),
            Some(message) => (0, message.clone()),
            None => (if text { 1 } else { 2 }, Fragmented::new(text)),
        };
        message.admit(payload, last)?;
        let result = self.write_frame(last, opcode, payload, Instant::now() + self.send_timeout);
        self.finish(result)?;
        self.sending = (!last).then_some(message);
        Ok(())
    }

    pub(super) fn send_close(&mut self, code: Option<u16>, reason: &str) -> Result<(), Error> {
        if !matches!(self.state, State::Open | State::CloseReceived) {
            return Err(Error::Closed);
        }
        if reason.len() > 123
            || code.is_some_and(|code| !valid_close_code(code))
            || (code.is_none() && !reason.is_empty())
        {
            return Err(Error::InvalidClose);
        }
        let mut payload = Vec::new();
        if let Some(code) = code {
            payload.extend_from_slice(&code.to_be_bytes());
            payload.extend_from_slice(reason.as_bytes());
        }
        let result = self.write_frame(true, 8, &payload, Instant::now() + self.send_timeout);
        self.finish(result)?;
        if self.state == State::CloseReceived {
            self.close_transport();
        } else {
            self.state = State::CloseSent;
        }
        Ok(())
    }

    pub(super) fn receive(&mut self) -> Result<Message, Error> {
        if matches!(self.state, State::Closed | State::CloseReceived) {
            return Err(Error::Closed);
        }
        let deadline = Instant::now() + self.timeout;
        let result = self.receive_until(deadline);
        if self.state == State::Open {
            let close_code: Option<u16> = match &result {
                Err(Error::Protocol | Error::InvalidClose) => Some(1002),
                Err(Error::InvalidUtf8) => Some(1007),
                Err(Error::MessageTooLarge) => Some(1009),
                _ => None,
            };
            if let Some(code) = close_code {
                // RFC 6455 section 7.1.7: attempt a close frame on an established
                // connection before failing, within the original operation deadline.
                if remaining_time(deadline).is_ok() {
                    let _ = self.write_frame(true, 8, &code.to_be_bytes(), deadline);
                }
            }
        }
        self.finish(result)
    }

    pub(super) fn receive_until(&mut self, deadline: Instant) -> Result<Message, Error> {
        loop {
            let (last, opcode, payload) = self.read_frame(deadline)?;
            match opcode {
                0..=2 => {
                    // RFC 6455 section 5.4: a message starts with its type and
                    // continues with opcode 0; messages do not interleave.
                    let mut message = match (opcode, self.receiving.take()) {
                        (0, Some(message)) => message,
                        (1 | 2, None) => Fragmented::new(opcode == 1),
                        _ => return Err(Error::Protocol),
                    };
                    message.admit(&payload, last)?;
                    if opcode != 0 && last {
                        return if message.text {
                            String::from_utf8(payload)
                                .map(Message::Text)
                                .map_err(|_| Error::InvalidUtf8)
                        } else {
                            Ok(Message::Binary(payload))
                        };
                    }
                    let text = message.text;
                    self.receiving = (!last).then_some(message);
                    return Ok(Message::Fragment {
                        text,
                        bytes: payload,
                        last,
                    });
                }
                8 => {
                    let (code, reason) = decode_close(&payload)?;
                    if self.state == State::Open && !self.auto_reply_close {
                        self.state = State::CloseReceived;
                    } else {
                        if self.state == State::Open {
                            self.write_frame(true, 8, &payload, deadline)?;
                        }
                        self.close_transport();
                    }
                    return Ok(Message::Close { code, reason });
                }
                9 => self.write_frame(true, 10, &payload, deadline)?,
                10 => {}
                _ => return Err(Error::Protocol),
            }
        }
    }

    /// The FIN bit, opcode and payload of the next frame.
    fn read_frame(&mut self, deadline: Instant) -> Result<(bool, u8, Vec<u8>), Error> {
        let mut header = [0; 2];
        self.read_exact(&mut header, deadline)?;
        let opcode = header[0] & 0x0f;
        if header[0] & 0x70 != 0 || header[1] & 0x80 != 0 {
            return Err(Error::Protocol);
        }
        if !matches!(opcode, 0..=2 | 8..=10) {
            return Err(Error::Protocol);
        }
        let control = opcode >= 8;
        let last = header[0] & 0x80 != 0;
        let length_marker = header[1] & 0x7f;
        if control && (!last || length_marker > 125) {
            return Err(Error::Protocol);
        }
        let length = match length_marker {
            126 => {
                let mut bytes = [0; 2];
                self.read_exact(&mut bytes, deadline)?;
                let length = u16::from_be_bytes(bytes);
                if length < 126 {
                    return Err(Error::Protocol);
                }
                u64::from(length)
            }
            127 => {
                let mut bytes = [0; 8];
                self.read_exact(&mut bytes, deadline)?;
                let length = u64::from_be_bytes(bytes);
                if !(65536..=i64::MAX as u64).contains(&length) {
                    return Err(Error::Protocol);
                }
                length
            }
            length => u64::from(length),
        };
        if length > MAX_MESSAGE_BYTES as u64 {
            return Err(Error::MessageTooLarge);
        }
        let mut payload = vec![0; length as usize];
        self.read_exact(&mut payload, deadline)?;
        Ok((last, opcode, payload))
    }

    fn write_frame(
        &mut self,
        last: bool,
        opcode: u8,
        payload: &[u8],
        deadline: Instant,
    ) -> Result<(), Error> {
        let mut mask = [0; 4];
        S::fill_mask(&mut mask)?;
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(u8::from(last) << 7 | opcode);
        match payload.len() {
            0..=125 => frame.push(0x80 | payload.len() as u8),
            126..=65535 => {
                frame.push(0x80 | 126);
                frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
            }
            _ => {
                frame.push(0x80 | 127);
                frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
            }
        }
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .zip(mask.iter().cycle())
                .map(|(byte, key)| byte ^ key),
        );

        let mut remaining = frame.as_slice();
        while !remaining.is_empty() {
            let stream = self.reader.as_mut().ok_or(Error::Closed)?.get_mut();
            stream.set_write_timeout(Some(remaining_time(deadline)?))?;
            match stream.write(remaining) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(count) => remaining = &remaining[count..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
        remaining_time(deadline)?;
        Ok(())
    }

    fn read_exact(&mut self, mut remaining: &mut [u8], deadline: Instant) -> Result<(), Error> {
        while !remaining.is_empty() {
            let reader = self.reader.as_mut().ok_or(Error::Closed)?;
            reader
                .get_ref()
                .set_read_timeout(Some(remaining_time(deadline)?))?;
            match reader.read(remaining) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
                Ok(count) => remaining = &mut remaining[count..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.into()),
            }
        }
        remaining_time(deadline)?;
        Ok(())
    }

    fn close_transport(&mut self) {
        self.state = State::Closed;
        if let Some(mut reader) = self.reader.take() {
            // Shutdown may fail on an already disconnected socket; taking the
            // reader also releases the owned socket descriptor in every case.
            let _ = reader.get_mut().shutdown(Shutdown::Both);
        }
    }

    pub(super) fn finish<T>(&mut self, result: Result<T, Error>) -> Result<T, Error> {
        if result.is_err() {
            self.close_transport();
        }
        result
    }
}

fn remaining_time(deadline: Instant) -> Result<Duration, Error> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero())
        .ok_or(Error::Timeout)
}

pub(super) fn valid_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999)
}

fn decode_close(payload: &[u8]) -> Result<(Option<u16>, String), Error> {
    if payload.is_empty() {
        return Ok((None, String::new()));
    }
    if payload.len() == 1 {
        return Err(Error::InvalidClose);
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    // RFC 6455 assigns 1010 to clients asking for an extension.
    if !valid_close_code(code) || code == 1010 {
        return Err(Error::InvalidClose);
    }
    let reason = std::str::from_utf8(&payload[2..])
        .map_err(|_| Error::InvalidUtf8)?
        .to_owned();
    Ok((Some(code), reason))
}

fn trim_ows(value: &str) -> &str {
    value.trim_matches([' ', '\t'])
}

fn has_token(headers: &[(&str, &str)], name: &str, token: &str) -> bool {
    headers.iter().any(|(field, value)| {
        field.eq_ignore_ascii_case(name)
            && value
                .split(',')
                .any(|part| trim_ows(part).eq_ignore_ascii_case(token))
    })
}

pub(super) fn base64_encode(bytes: &[u8]) -> String {
    let mut result = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        result.push(char::from(BASE64[(first >> 2) as usize]));
        result.push(char::from(
            BASE64[((first & 3) << 4 | second >> 4) as usize],
        ));
        result.push(if chunk.len() > 1 {
            char::from(BASE64[((second & 15) << 2 | third >> 6) as usize])
        } else {
            '='
        });
        result.push(if chunk.len() > 2 {
            char::from(BASE64[(third & 63) as usize])
        } else {
            '='
        });
    }
    result
}
