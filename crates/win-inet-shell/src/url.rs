// SPDX-License-Identifier: GPL-3.0-or-later

//! URL syntax from RFC 3986 and the WinINet component model.
//!
//! The parser keeps the six generic components apart, resolves references with
//! the strict algorithm of RFC 3986 section 5.2, removes dot segments, and
//! validates percent escapes when asked. It is shared by the guest `wininet.dll`
//! and `urlmon.dll` surfaces; it performs no network access and does not read
//! the host environment.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// The largest URL this crate accepts. Windows limits a URL to 2,083
/// characters in many caches; the synthetic runtime keeps a bounded, larger
/// limit so a caller learns about a bad input without a host allocation.
pub const MAX_URL_CHARS: usize = 32_768;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlError {
    Empty,
    TooLong,
    InvalidScheme,
    InvalidPort,
    MissingHost,
    InvalidHost,
    InvalidIpv6,
    InvalidCharacter,
    InvalidPercentEscape,
    RelativeWithoutBase,
    UnsupportedScheme,
}

impl fmt::Display for UrlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Empty => "empty URL",
            Self::TooLong => "URL exceeds the supported length",
            Self::InvalidScheme => "invalid URL scheme",
            Self::InvalidPort => "invalid URL port",
            Self::MissingHost => "URL has no host",
            Self::InvalidHost => "invalid URL host",
            Self::InvalidIpv6 => "invalid IPv6 literal",
            Self::InvalidCharacter => "character is not allowed in a URL",
            Self::InvalidPercentEscape => "invalid percent escape",
            Self::RelativeWithoutBase => "a relative reference needs an absolute base",
            Self::UnsupportedScheme => "unsupported URL scheme",
        })
    }
}

impl std::error::Error for UrlError {}

/// Public `INTERNET_SCHEME` values for the schemes this runtime recognises.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum SchemeKind {
    Http = 1,
    Https = 2,
    Ftp = 3,
    File = 4,
    Gopher = 5,
    Unknown = 0,
}

impl SchemeKind {
    pub fn from_scheme(scheme: &str) -> Self {
        if scheme.eq_ignore_ascii_case("http") {
            Self::Http
        } else if scheme.eq_ignore_ascii_case("https") {
            Self::Https
        } else if scheme.eq_ignore_ascii_case("ftp") {
            Self::Ftp
        } else if scheme.eq_ignore_ascii_case("file") {
            Self::File
        } else if scheme.eq_ignore_ascii_case("gopher") {
            Self::Gopher
        } else {
            Self::Unknown
        }
    }

    pub fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
            Self::Ftp => 21,
            Self::Gopher => 70,
            Self::File | Self::Unknown => 0,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Url {
    /// Lower-case scheme. An absolute URL always has one.
    pub scheme: String,
    pub user: Option<String>,
    pub password: Option<String>,
    /// IPv6 literals are stored without the brackets; `host_is_ipv6` records
    /// the original form so creation can put them back.
    pub host: Option<String>,
    pub host_is_ipv6: bool,
    pub port: Option<u16>,
    /// Path without a query or fragment. An authority form always starts
    /// with `/`; a path-only reference may be empty.
    pub path: String,
    pub query: Option<String>,
    pub fragment: Option<String>,
}

impl Url {
    pub fn scheme_kind(&self) -> SchemeKind {
        SchemeKind::from_scheme(&self.scheme)
    }

    pub fn default_port(&self) -> u16 {
        self.scheme_kind().default_port()
    }

    pub fn effective_port(&self) -> u16 {
        self.port.unwrap_or(self.default_port())
    }

    /// `?query` and `#fragment` together, the WinINet extra-information view.
    pub fn extra_info(&self) -> Option<String> {
        let mut text = String::new();
        if let Some(query) = &self.query {
            text.push('?');
            text.push_str(query);
        }
        if let Some(fragment) = &self.fragment {
            text.push('#');
            text.push_str(fragment);
        }
        (!text.is_empty()).then_some(text)
    }

    /// Host and optional non-default port, without user information.
    pub fn authority(&self) -> String {
        let mut text = String::new();
        if let Some(host) = &self.host {
            if self.host_is_ipv6 {
                text.push('[');
                text.push_str(host);
                text.push(']');
            } else {
                text.push_str(host);
            }
        }
        if let Some(port) = self.port
            && port != self.default_port()
        {
            text.push(':');
            text.push_str(&port.to_string());
        }
        text
    }

    /// The origin portion `scheme://authority`.
    pub fn origin(&self) -> String {
        if self.host.is_some() {
            format!("{}://{}", self.scheme, self.authority())
        } else {
            format!("{}:", self.scheme)
        }
    }

    /// A canonical absolute URL: lower-case scheme and host, no default port,
    /// RFC 3986 dot-segment removal, and upper-case hexadecimal in percent
    /// escapes. Unreserved escapes are decoded.
    pub fn to_canonical_string(&self) -> Result<String, UrlError> {
        if self.scheme.is_empty() {
            return Err(UrlError::RelativeWithoutBase);
        }
        validate_scheme(&self.scheme)?;
        let mut text = String::new();
        text.push_str(&self.scheme.to_ascii_lowercase());
        text.push(':');
        if self.host.is_none() && self.scheme.eq_ignore_ascii_case("file") {
            // The file scheme keeps the empty authority of `file:///C:/...`.
            text.push_str("//");
        }
        if self.host.is_some() {
            text.push_str("//");
            if let Some(user) = &self.user {
                text.push_str(&normalize_percent(user)?);
                if let Some(password) = &self.password {
                    text.push(':');
                    text.push_str(&normalize_percent(password)?);
                }
                text.push('@');
            }
            if let Some(host) = &self.host {
                if self.host_is_ipv6 {
                    text.push('[');
                    text.push_str(&host.to_ascii_lowercase());
                    text.push(']');
                } else {
                    text.push_str(&host.to_ascii_lowercase());
                }
            }
            if let Some(port) = self.port
                && port != self.default_port()
            {
                text.push(':');
                text.push_str(&port.to_string());
            }
        }
        let mut path = remove_dot_segments(&normalize_percent(&self.path)?);
        if self.host.is_some() && path.is_empty() {
            path.push('/');
        }
        text.push_str(&path);
        if let Some(query) = &self.query {
            text.push('?');
            text.push_str(&normalize_percent(query)?);
        }
        if let Some(fragment) = &self.fragment {
            text.push('#');
            text.push_str(&normalize_percent(fragment)?);
        }
        Ok(text)
    }
}

impl fmt::Display for Url {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_canonical_string().unwrap_or_default())
    }
}

fn validate_scheme(scheme: &str) -> Result<(), UrlError> {
    let mut bytes = scheme.bytes();
    match bytes.next() {
        Some(first) if first.is_ascii_alphabetic() => {}
        _ => return Err(UrlError::InvalidScheme),
    }
    if bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.')) {
        Ok(())
    } else {
        Err(UrlError::InvalidScheme)
    }
}

/// Split `scheme:` from the rest when the prefix is a valid scheme.
fn split_scheme(text: &str) -> Option<(&str, &str)> {
    let colon = text.find(':')?;
    // A colon after the first `/`, `?` or `#` belongs to the path.
    let stop = text.find(['/', '?', '#']).unwrap_or(text.len());
    if colon > stop {
        return None;
    }
    let scheme = &text[..colon];
    validate_scheme(scheme).ok()?;
    Some((scheme, &text[colon + 1..]))
}

struct Authority {
    user: Option<String>,
    password: Option<String>,
    host: String,
    host_is_ipv6: bool,
    port: Option<u16>,
}

fn parse_authority(authority: &str) -> Result<Authority, UrlError> {
    let (userinfo, hostport) = match authority.rsplit_once('@') {
        Some((userinfo, hostport)) => (Some(userinfo), hostport),
        None => (None, authority),
    };
    let (user, password) = match userinfo {
        Some(userinfo) => match userinfo.split_once(':') {
            Some((user, password)) => (
                Some(percent_decode_utf8_lenient(user)?),
                Some(percent_decode_utf8_lenient(password)?),
            ),
            None => (Some(percent_decode_utf8_lenient(userinfo)?), None),
        },
        None => (None, None),
    };
    if hostport.is_empty() {
        return Err(UrlError::MissingHost);
    }
    if let Some(rest) = hostport.strip_prefix('[') {
        let close = rest.find(']').ok_or(UrlError::InvalidIpv6)?;
        let literal = &rest[..close];
        let suffix = &rest[close + 1..];
        if !suffix.is_empty() && !suffix.starts_with(':') {
            return Err(UrlError::InvalidIpv6);
        }
        if Ipv6Addr::from_str(literal).is_err() {
            return Err(UrlError::InvalidIpv6);
        }
        let port = parse_port(suffix.strip_prefix(':'))?;
        return Ok(Authority {
            user,
            password,
            host: literal.to_ascii_lowercase(),
            host_is_ipv6: true,
            port,
        });
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => (host, parse_port(Some(port))?),
        Some(_) => return Err(UrlError::InvalidHost),
        None => (hostport, None),
    };
    if host.is_empty() {
        return Err(UrlError::MissingHost);
    }
    validate_reg_name(host)?;
    Ok(Authority {
        user,
        password,
        host: host.to_ascii_lowercase(),
        host_is_ipv6: false,
        port,
    })
}

fn parse_port(text: Option<&str>) -> Result<Option<u16>, UrlError> {
    let Some(text) = text else {
        return Ok(None);
    };
    if text.is_empty() {
        return Ok(None);
    }
    if !text.bytes().all(|byte| byte.is_ascii_digit()) || text.len() > 5 {
        return Err(UrlError::InvalidPort);
    }
    text.parse::<u16>()
        .map(Some)
        .map_err(|_| UrlError::InvalidPort)
}

/// A reg-name allows unreserved characters, sub-delims and percent escapes.
fn validate_reg_name(host: &str) -> Result<(), UrlError> {
    if host.is_empty() {
        return Err(UrlError::MissingHost);
    }
    let bytes = host.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' {
            if index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit()
            {
                return Err(UrlError::InvalidPercentEscape);
            }
            index += 3;
            continue;
        }
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            index += 1;
            continue;
        }
        // Sub-delims are legal in a registered name, though a DNS host
        // normally has none of them.
        if matches!(
            byte,
            b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b';' | b'='
        ) {
            index += 1;
            continue;
        }
        return Err(UrlError::InvalidHost);
    }
    Ok(())
}

/// Parse an absolute URL. A relative reference is refused here; use
/// [`resolve`] to combine one with an absolute base.
pub fn parse(input: &str) -> Result<Url, UrlError> {
    if input.is_empty() {
        return Err(UrlError::Empty);
    }
    if input.chars().count() > MAX_URL_CHARS {
        return Err(UrlError::TooLong);
    }
    let (scheme, rest) = split_scheme(input).ok_or(UrlError::RelativeWithoutBase)?;
    let (without_fragment, fragment) = match rest.split_once('#') {
        Some((head, tail)) => (head, Some(tail.to_string())),
        None => (rest, None),
    };
    let (without_query, query) = match without_fragment.split_once('?') {
        Some((head, tail)) => (head, Some(tail.to_string())),
        None => (without_fragment, None),
    };
    let (authority, path) = if let Some(after) = without_query.strip_prefix("//") {
        match after.find('/') {
            Some(slash) => (Some(&after[..slash]), &after[slash..]),
            None => (Some(after), ""),
        }
    } else {
        (None, without_query)
    };
    let scheme = scheme.to_ascii_lowercase();
    // RFC 8089 names `file:///` with an empty authority as the local form.
    let parsed_authority = match authority {
        Some("") if scheme == "file" => None,
        Some(authority) => Some(parse_authority(authority)?),
        None => None,
    };
    if parsed_authority.is_none() && !matches!(scheme.as_str(), "file" | "mailto" | "data") {
        return Err(UrlError::MissingHost);
    }
    validate_path(path)?;
    if let Some(query) = &query {
        validate_component(query)?;
    }
    if let Some(fragment) = &fragment {
        validate_component(fragment)?;
    }
    Ok(Url {
        scheme,
        user: parsed_authority.as_ref().and_then(|a| a.user.clone()),
        password: parsed_authority.as_ref().and_then(|a| a.password.clone()),
        host: parsed_authority.as_ref().map(|a| a.host.clone()),
        host_is_ipv6: parsed_authority.as_ref().is_some_and(|a| a.host_is_ipv6),
        port: parsed_authority.as_ref().and_then(|a| a.port),
        path: path.to_string(),
        query,
        fragment,
    })
}

fn validate_path(path: &str) -> Result<(), UrlError> {
    validate_component(path)
}

fn validate_component(text: &str) -> Result<(), UrlError> {
    for ch in text.chars() {
        if ch.is_control()
            || ch == ' '
            || matches!(ch, '"' | '<' | '>' | '\\' | '^' | '`' | '{' | '|' | '}')
        {
            return Err(UrlError::InvalidCharacter);
        }
    }
    // Every percent sign must introduce two hexadecimal digits. RFC 3986
    // percent-encoding is strict; callers that want to repair a loose URL use
    // `canonicalize_url` with the escape flag.
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit()
            {
                return Err(UrlError::InvalidPercentEscape);
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    Ok(())
}

/// RFC 3986 section 5.2.4.
pub fn remove_dot_segments(path: &str) -> String {
    let mut input = path.to_string();
    let mut output = String::new();
    while !input.is_empty() {
        if input.starts_with("../") {
            input.drain(..3);
        } else if input.starts_with("./") {
            input.drain(..2);
        } else if input.starts_with("/./") {
            input.replace_range(..3, "/");
        } else if input == "/." {
            input = "/".into();
        } else if input.starts_with("/../") {
            input.replace_range(..4, "/");
            truncate_last_segment(&mut output);
        } else if input == "/.." {
            input = "/".into();
            truncate_last_segment(&mut output);
        } else if input == "." || input == ".." {
            input.clear();
        } else {
            let end = if let Some(rest) = input.strip_prefix('/') {
                rest.find('/').map_or(input.len(), |at| at + 1)
            } else {
                input.find('/').unwrap_or(input.len())
            };
            output.push_str(&input[..end]);
            input.drain(..end);
        }
    }
    output
}

fn truncate_last_segment(output: &mut String) {
    match output.rfind('/') {
        Some(at) => output.truncate(at),
        None => output.clear(),
    }
}

/// Decode every percent escape to bytes. A malformed escape is an error.
pub fn percent_decode(input: &str) -> Result<Vec<u8>, UrlError> {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let pair = bytes
                .get(index + 1..index + 3)
                .ok_or(UrlError::InvalidPercentEscape)?;
            let high = hex_value(pair[0]).ok_or(UrlError::InvalidPercentEscape)?;
            let low = hex_value(pair[1]).ok_or(UrlError::InvalidPercentEscape)?;
            output.push(high << 4 | low);
            index += 3;
        } else {
            output.push(bytes[index]);
            index += 1;
        }
    }
    Ok(output)
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decode percent escapes and require valid UTF-8.
pub fn percent_decode_utf8(input: &str) -> Result<String, UrlError> {
    String::from_utf8(percent_decode(input)?).map_err(|_| UrlError::InvalidCharacter)
}

/// Decode percent escapes that form whole UTF-8 sequences. Callers parsing
/// already-validated user information use this to keep a bended input
/// usable; the strict form is [`percent_decode_utf8`].
fn percent_decode_utf8_lenient(input: &str) -> Result<String, UrlError> {
    match percent_decode(input) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(UrlError::InvalidPercentEscape) => Ok(input.to_string()),
        Err(error) => Err(error),
    }
}

/// Encode `input` as UTF-8 and percent-escape every byte outside the
/// unreserved set and `extra_safe`.
pub fn percent_encode(input: &str, extra_safe: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut output = String::with_capacity(input.len());
    for byte in input.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~');
        if unreserved || extra_safe.contains(&byte) {
            output.push(char::from(byte));
        } else {
            output.push('%');
            output.push(char::from(HEX[(byte >> 4) as usize]));
            output.push(char::from(HEX[(byte & 0xf) as usize]));
        }
    }
    output
}

/// Decode escapes of unreserved characters and upper-case the hexadecimal
/// digits of every remaining escape. This is the RFC 3986 section 6.2.2
/// syntax-based normalization.
pub fn normalize_percent(input: &str) -> Result<String, UrlError> {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let pair = bytes
                .get(index + 1..index + 3)
                .ok_or(UrlError::InvalidPercentEscape)?;
            let high = hex_value(pair[0]).ok_or(UrlError::InvalidPercentEscape)?;
            let low = hex_value(pair[1]).ok_or(UrlError::InvalidPercentEscape)?;
            let decoded = high << 4 | low;
            if decoded.is_ascii_alphanumeric() || matches!(decoded, b'-' | b'.' | b'_' | b'~') {
                output.push(char::from(decoded));
            } else {
                output.push('%');
                output.push(char::from(b"0123456789ABCDEF"[high as usize]));
                output.push(char::from(b"0123456789ABCDEF"[low as usize]));
            }
            index += 3;
        } else {
            output.push(char::from(bytes[index]));
            index += 1;
        }
    }
    Ok(output)
}

fn merge_paths(base: &Url, reference: &str) -> String {
    if base.host.is_some() && base.path.is_empty() {
        return format!("/{reference}");
    }
    match base.path.rfind('/') {
        Some(at) => format!("{}{reference}", &base.path[..=at]),
        None => reference.to_string(),
    }
}

/// RFC 3986 section 5.2.2 reference resolution with a strict parser.
pub fn resolve(base: &Url, reference: &str) -> Result<Url, UrlError> {
    if base.scheme.is_empty() {
        return Err(UrlError::RelativeWithoutBase);
    }
    if reference.chars().count() > MAX_URL_CHARS {
        return Err(UrlError::TooLong);
    }
    let (reference, fragment) = match reference.split_once('#') {
        Some((head, tail)) => (head, Some(tail.to_string())),
        None => (reference, None),
    };
    let (scheme, rest) = match split_scheme(reference) {
        Some((scheme, rest)) => (Some(scheme.to_ascii_lowercase()), rest),
        None => (None, reference),
    };
    let (without_query, query) = match rest.split_once('?') {
        Some((head, tail)) => (head, Some(tail.to_string())),
        None => (rest, None),
    };
    let (authority, path) = if let Some(after) = without_query.strip_prefix("//") {
        match after.find('/') {
            Some(slash) => (Some(&after[..slash]), &after[slash..]),
            None => (Some(after), ""),
        }
    } else {
        (None, without_query)
    };
    let parsed_authority = authority.map(parse_authority).transpose()?;
    validate_path(path)?;
    if let Some(query) = &query {
        validate_component(query)?;
    }
    if let Some(fragment) = &fragment {
        validate_component(fragment)?;
    }
    if let Some(scheme) = scheme {
        let mut result = Url {
            scheme,
            path: remove_dot_segments(path),
            query,
            fragment,
            ..Url::default()
        };
        if let Some(authority) = parsed_authority {
            apply_authority(&mut result, authority);
        }
        return Ok(result);
    }
    let mut result = base.clone();
    if let Some(authority) = parsed_authority {
        apply_authority(&mut result, authority);
        result.path = remove_dot_segments(path);
        result.query = query;
    } else {
        result.user = base.user.clone();
        result.password = base.password.clone();
        result.host = base.host.clone();
        result.host_is_ipv6 = base.host_is_ipv6;
        result.port = base.port;
        if path.is_empty() {
            result.path = base.path.clone();
            result.query = query.or_else(|| base.query.clone());
        } else if path.starts_with('/') {
            result.path = remove_dot_segments(path);
            result.query = query;
        } else {
            let merged = merge_paths(base, path);
            result.path = remove_dot_segments(&merged);
            result.query = query;
        }
    }
    result.fragment = fragment;
    Ok(result)
}

fn apply_authority(url: &mut Url, authority: Authority) {
    url.user = authority.user;
    url.password = authority.password;
    url.host = Some(authority.host);
    url.host_is_ipv6 = authority.host_is_ipv6;
    url.port = authority.port;
}

/// The WinINet `InternetCombineUrl` behaviour: an absolute reference wins,
/// otherwise the reference resolves against the base document exactly as a
/// hyperlink on that document would.
pub fn combine_url(base: &Url, reference: &str) -> Result<Url, UrlError> {
    resolve(base, reference)
}

/// Repair and canonicalise a URL supplied by a guest. `escape` escapes raw
/// spaces and non-ASCII characters before the strict parse, as the WinINet
/// `ICU_ESCAPE` flag documents. A malformed percent escape is an error.
pub fn canonicalize_url(input: &str, escape: bool) -> Result<String, UrlError> {
    let prepared = if escape {
        escape_unsafe(input)
    } else {
        input.to_string()
    };
    let url = if split_scheme(&prepared).is_some() {
        parse(&prepared)?
    } else {
        parse(&format!("http://{prepared}"))?
    };
    url.to_canonical_string()
}

/// Escape bytes that cannot appear literally in a URL. Percent signs are
/// left alone so valid escapes stay valid and invalid ones are reported.
fn escape_unsafe(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch == '%' {
            output.push('%');
        } else if ch.is_ascii() {
            let byte = ch as u8;
            if byte < 0x20 || byte == 0x7f || byte == b' ' {
                output.push_str(&format!("%{byte:02X}"));
            } else {
                output.push(ch);
            }
        } else {
            let mut buffer = [0u8; 4];
            for byte in ch.encode_utf8(&mut buffer).bytes() {
                output.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    output
}

/// Components for `InternetCreateUrl` and `CoInternetCombineUrl`.
#[derive(Debug, Clone, Default)]
pub struct CreateUrl {
    pub scheme: String,
    pub user: Option<String>,
    pub password: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub path: Option<String>,
    pub query: Option<String>,
    pub fragment: Option<String>,
    pub escape: bool,
    pub omit_default_port: bool,
}

pub fn create_url(parts: &CreateUrl) -> Result<String, UrlError> {
    if parts.scheme.is_empty() {
        return Err(UrlError::InvalidScheme);
    }
    validate_scheme(&parts.scheme)?;
    let kind = SchemeKind::from_scheme(&parts.scheme);
    let mut url = Url {
        scheme: parts.scheme.to_ascii_lowercase(),
        user: parts.user.clone().filter(|text| !text.is_empty()),
        password: parts.password.clone().filter(|text| !text.is_empty()),
        host: parts.host.clone().filter(|text| !text.is_empty()),
        host_is_ipv6: parts
            .host
            .as_deref()
            .is_some_and(|host| host.contains(':') && Ipv6Addr::from_str(host).is_ok()),
        port: parts.port,
        path: parts.path.clone().unwrap_or_default(),
        query: parts.query.clone().filter(|text| !text.is_empty()),
        fragment: parts.fragment.clone().filter(|text| !text.is_empty()),
    };
    if url.password.is_some() && url.user.is_none() {
        return Err(UrlError::InvalidHost);
    }
    if url.host.is_none() && !matches!(kind, SchemeKind::File) {
        return Err(UrlError::MissingHost);
    }
    if url.host.is_some() && !url.path.starts_with('/') {
        url.path.insert(0, '/');
    }
    if parts.omit_default_port && url.port == Some(kind.default_port()) {
        url.port = None;
    }
    if parts.escape {
        url.path = normalize_percent(&escape_unsafe(&url.path))?;
        url.query = url
            .query
            .map(|query| normalize_percent(&escape_unsafe(&query)))
            .transpose()?;
        url.fragment = url
            .fragment
            .map(|fragment| normalize_percent(&escape_unsafe(&fragment)))
            .transpose()?;
    }
    url.to_canonical_string()
}

/// Whether a string is an absolute URL with a supported component shape.
pub fn is_valid_url(input: &str) -> bool {
    parse(input).is_ok()
}

/// ASCII case-insensitive comparison of canonical forms, as
/// `CoInternetCompareUrl` documents for equivalent URLs.
pub fn compare_url(left: &str, right: &str) -> Result<bool, UrlError> {
    Ok(canonicalize_url(left, true)? == canonicalize_url(right, true)?)
}

/// Recognise a literal loopback host. No DNS lookup happens in this crate.
pub fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case("loopback") {
        return true;
    }
    if let Ok(address) = Ipv4Addr::from_str(host) {
        return address.is_loopback();
    }
    if let Ok(address) = Ipv6Addr::from_str(host) {
        return address.is_loopback();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_generic_components() {
        let url = parse("https://user:pa%20ss@example.com:8443/a/b?q=1#frag").unwrap();
        assert_eq!(url.scheme, "https");
        assert_eq!(url.user.as_deref(), Some("user"));
        assert_eq!(url.password.as_deref(), Some("pa ss"));
        assert_eq!(url.host.as_deref(), Some("example.com"));
        assert_eq!(url.port, Some(8443));
        assert_eq!(url.path, "/a/b");
        assert_eq!(url.query.as_deref(), Some("q=1"));
        assert_eq!(url.fragment.as_deref(), Some("frag"));
        assert_eq!(url.extra_info().as_deref(), Some("?q=1#frag"));
    }

    #[test]
    fn parses_ipv6_and_ipv4_hosts() {
        let url = parse("http://[::1]:8080/").unwrap();
        assert_eq!(url.host.as_deref(), Some("::1"));
        assert!(url.host_is_ipv6);
        assert_eq!(url.port, Some(8080));
        let url = parse("http://127.0.0.1/").unwrap();
        assert_eq!(url.host.as_deref(), Some("127.0.0.1"));
        assert!(!url.host_is_ipv6);
        assert!(is_loopback_host(url.host.as_deref().unwrap()));
    }

    #[test]
    fn rejects_bad_ports_and_escapes() {
        assert_eq!(parse("http://a:99999/"), Err(UrlError::InvalidPort));
        assert_eq!(parse("http://a:x/"), Err(UrlError::InvalidPort));
        assert_eq!(parse("http://a/%zz"), Err(UrlError::InvalidPercentEscape));
        assert_eq!(parse("relative/path"), Err(UrlError::RelativeWithoutBase));
        assert_eq!(parse("http:///x"), Err(UrlError::MissingHost));
    }

    #[test]
    fn removes_dot_segments_by_the_rfc_algorithm() {
        for (input, expected) in [
            ("/a/b/c/./../../g", "/a/g"),
            ("/./g", "/g"),
            ("/../g", "/g"),
            ("mid/content=5/../6", "mid/6"),
            ("/a/..", "/"),
            ("/a/.", "/a/"),
        ] {
            assert_eq!(remove_dot_segments(input), expected, "{input}");
        }
    }

    #[test]
    fn resolves_rfc_3986_section_5_4_examples() {
        let base = parse("http://a/b/c/d;p?q").unwrap();
        for (reference, expected) in [
            ("g", "http://a/b/c/g"),
            ("./g", "http://a/b/c/g"),
            ("g/", "http://a/b/c/g/"),
            ("/g", "http://a/g"),
            ("//g", "http://g/"),
            ("?y", "http://a/b/c/d;p?y"),
            ("g?y", "http://a/b/c/g?y"),
            ("#s", "http://a/b/c/d;p?q#s"),
            ("g#s", "http://a/b/c/g#s"),
            ("g?y#s", "http://a/b/c/g?y#s"),
            (";x", "http://a/b/c/;x"),
            ("g;x", "http://a/b/c/g;x"),
            ("g;x?y#s", "http://a/b/c/g;x?y#s"),
            (".", "http://a/b/c/"),
            ("./", "http://a/b/c/"),
            ("..", "http://a/b/"),
            ("../", "http://a/b/"),
            ("../g", "http://a/b/g"),
            ("../..", "http://a/"),
            ("../../", "http://a/"),
            ("../../g", "http://a/g"),
            ("../../../g", "http://a/g"),
            ("/./g", "http://a/g"),
            ("/../g", "http://a/g"),
            ("g.", "http://a/b/c/g."),
            (".g", "http://a/b/c/.g"),
            ("g..", "http://a/b/c/g.."),
            ("..g", "http://a/b/c/..g"),
            ("./../g", "http://a/b/g"),
            ("./g/.", "http://a/b/c/g/"),
            ("g/./h", "http://a/b/c/g/h"),
            ("g/../h", "http://a/b/c/h"),
        ] {
            assert_eq!(
                resolve(&base, reference)
                    .unwrap()
                    .to_canonical_string()
                    .unwrap(),
                expected,
                "{reference}"
            );
        }
    }

    #[test]
    fn canonical_form_normalises_case_escapes_and_ports() {
        let url = parse("HTTP://Example.COM:80/a/%7euser/%2f?q=%41#F").unwrap();
        assert_eq!(
            url.to_canonical_string().unwrap(),
            "http://example.com/a/~user/%2F?q=A#F"
        );
        let url = parse("https://example.com:443").unwrap();
        assert_eq!(url.to_canonical_string().unwrap(), "https://example.com/");
    }

    #[test]
    fn percent_helpers_round_trip_utf8() {
        let encoded = percent_encode("caf\u{e9} /x", b"/");
        assert_eq!(encoded, "caf%C3%A9%20/x");
        assert_eq!(percent_decode_utf8(&encoded).unwrap(), "caf\u{e9} /x");
        assert_eq!(percent_decode("%zz"), Err(UrlError::InvalidPercentEscape));
        assert_eq!(normalize_percent("%7e%2f%41").unwrap(), "~%2FA");
    }

    #[test]
    fn creates_from_components_and_escapes() {
        let text = create_url(&CreateUrl {
            scheme: "http".into(),
            host: Some("example.com".into()),
            path: Some("a b".into()),
            port: Some(80),
            escape: true,
            omit_default_port: true,
            ..CreateUrl::default()
        })
        .unwrap();
        assert_eq!(text, "http://example.com/a%20b");
        assert_eq!(
            create_url(&CreateUrl {
                scheme: "file".into(),
                path: Some("/tmp/x".into()),
                ..CreateUrl::default()
            })
            .unwrap(),
            "file:///tmp/x"
        );
    }

    #[test]
    fn canonicalizer_adds_the_default_scheme_and_escapes() {
        assert_eq!(
            canonicalize_url("example.com/a b", true).unwrap(),
            "http://example.com/a%20b"
        );
        assert_eq!(
            canonicalize_url("https://EXAMPLE.com/%7e", false).unwrap(),
            "https://example.com/~"
        );
        assert!(compare_url("HTTP://example.com:80/a", "http://example.com/a").unwrap());
    }
}
