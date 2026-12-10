//! RFC 3986 URI references and UTF-8 form decoding.
const MAX_URI_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UriError {
    Syntax,
    Encoding,
    Bounds,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uri {
    pub scheme: String,
    pub username: String,
    pub password: String,
    pub host: String,
    pub port: Option<u16>,
    pub path: String,
    pub query: String,
    pub fragment: String,
    pub absolute_uri: String,
    reference: Reference,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Reference {
    scheme: Option<String>,
    authority: Option<String>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
}

fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}
fn sub_delim(byte: u8) -> bool {
    b"!$&'()*+,;=".contains(&byte)
}
fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}
fn escaped(pair: &[u8]) -> Result<u8, UriError> {
    if pair.len() != 2 {
        return Err(UriError::Syntax);
    }
    Ok(hex(pair[0]).ok_or(UriError::Syntax)? * 16 + hex(pair[1]).ok_or(UriError::Syntax)?)
}
fn normalize(input: &str, allowed: impl Fn(u8) -> bool) -> Result<String, UriError> {
    let mut result = String::new();
    let mut bytes = input.as_bytes().iter().copied();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let a = bytes.next().ok_or(UriError::Syntax)?;
            let b = bytes.next().ok_or(UriError::Syntax)?;
            let value = escaped(&[a, b])?;
            if unreserved(value) {
                result.push(char::from(value));
            } else {
                result.push('%');
                result.push(char::from(a.to_ascii_uppercase()));
                result.push(char::from(b.to_ascii_uppercase()));
            }
        } else if unreserved(byte) || allowed(byte) {
            result.push(char::from(byte));
        } else {
            return Err(UriError::Syntax);
        }
    }
    Ok(result)
}
fn pchar(byte: u8) -> bool {
    sub_delim(byte) || matches!(byte, b':' | b'@')
}
fn scheme_valid(scheme: &str) -> bool {
    let mut bytes = scheme.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
}
impl Reference {
    fn parse(input: &str) -> Result<Self, UriError> {
        if input.len() > MAX_URI_BYTES {
            return Err(UriError::Bounds);
        }
        let (input, fragment) = input
            .split_once('#')
            .map_or((input, None), |(a, b)| (a, Some(b)));
        let (input, query) = input
            .split_once('?')
            .map_or((input, None), |(a, b)| (a, Some(b)));
        let scheme_end = input.find(':').filter(|&i| !input[..i].contains('/'));
        let (scheme, input) = match scheme_end {
            Some(end) if scheme_valid(&input[..end]) => {
                (Some(input[..end].to_ascii_lowercase()), &input[end + 1..])
            }
            Some(_) => return Err(UriError::Syntax),
            None => (None, input),
        };
        let (authority, path) = match input.strip_prefix("//") {
            Some(rest) => {
                let (authority, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
                (Some(normalize_authority(authority)?), path)
            }
            None => (None, input),
        };
        let path = normalize(path, |b| pchar(b) || b == b'/')?;
        let query_or_fragment =
            |value: &str| normalize(value, |b| pchar(b) || matches!(b, b'/' | b'?'));
        Ok(Self {
            scheme,
            authority,
            path,
            query: query.map(query_or_fragment).transpose()?,
            fragment: fragment.map(query_or_fragment).transpose()?,
        })
    }
    fn render(&self) -> String {
        let mut output = String::new();
        if let Some(scheme) = &self.scheme {
            output.push_str(scheme);
            output.push(':');
        }
        if let Some(authority) = &self.authority {
            output.push_str("//");
            output.push_str(authority);
        }
        output.push_str(&self.path);
        if let Some(query) = &self.query {
            output.push('?');
            output.push_str(query);
        }
        if let Some(fragment) = &self.fragment {
            output.push('#');
            output.push_str(fragment);
        }
        output
    }
}

fn split_authority(authority: &str) -> Result<(&str, &str, Option<&str>), UriError> {
    let (userinfo, hostport) = authority.rsplit_once('@').unwrap_or(("", authority));
    let (host, port) = if hostport.starts_with('[') {
        let end = hostport.find(']').ok_or(UriError::Syntax)? + 1;
        let (host, suffix) = hostport.split_at(end);
        let literal = &host[1..end - 1];
        if literal.parse::<std::net::Ipv6Addr>().is_err() && !valid_ipvfuture(literal) {
            return Err(UriError::Syntax);
        }
        let port = if suffix.is_empty() {
            None
        } else {
            Some(suffix.strip_prefix(':').ok_or(UriError::Syntax)?)
        };
        (host, port)
    } else {
        hostport
            .rsplit_once(':')
            .map_or((hostport, None), |(host, port)| (host, Some(port)))
    };
    if let Some(port) = port
        && !port.is_empty()
        && (!port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err())
    {
        return Err(UriError::Syntax);
    }
    Ok((userinfo, host, port))
}
fn valid_ipvfuture(literal: &str) -> bool {
    let Some(rest) = literal.strip_prefix(['v', 'V']) else {
        return false;
    };
    let Some((version, address)) = rest.split_once('.') else {
        return false;
    };
    !version.is_empty()
        && version.bytes().all(|b| b.is_ascii_hexdigit())
        && !address.is_empty()
        && address
            .bytes()
            .all(|b| unreserved(b) || sub_delim(b) || b == b':')
}
fn normalize_authority(authority: &str) -> Result<String, UriError> {
    let (userinfo, host, port) = split_authority(authority)?;
    let mut output = String::new();
    if authority.contains('@') {
        output.push_str(&normalize(userinfo, |b| sub_delim(b) || b == b':')?);
        output.push('@');
    }
    if host.starts_with('[') {
        output.push_str(&host.to_ascii_lowercase());
    } else {
        // Lowercase literal host characters, retaining uppercase hex escapes.
        let normalized = normalize(host, sub_delim)?;
        let mut bytes = normalized.bytes();
        while let Some(byte) = bytes.next() {
            if byte == b'%' {
                output.push('%');
                output.push(char::from(bytes.next().ok_or(UriError::Syntax)?));
                output.push(char::from(bytes.next().ok_or(UriError::Syntax)?));
            } else {
                output.push(char::from(byte.to_ascii_lowercase()));
            }
        }
    }
    if let Some(port) = port {
        output.push(':');
        output.push_str(port);
    }
    Ok(output)
}

// RFC 3986 section 5.2.4. Work through the input one segment at a time.
fn remove_dot_segments(mut input: &str) -> String {
    let mut output = String::new();
    while !input.is_empty() {
        if let Some(rest) = input
            .strip_prefix("../")
            .or_else(|| input.strip_prefix("./"))
        {
            input = rest;
        } else if input.starts_with("/./") {
            input = &input[2..];
        } else if input == "/." {
            input = "/";
        } else if input.starts_with("/../") || input == "/.." {
            input = if input == "/.." { "/" } else { &input[3..] };
            output.truncate(output.rfind('/').unwrap_or(0));
        } else if input == "." || input == ".." {
            break;
        } else {
            let start = usize::from(input.starts_with('/'));
            let end = input[start..].find('/').map_or(input.len(), |i| start + i);
            output.push_str(&input[..end]);
            input = &input[end..];
        }
    }
    output
}

impl Uri {
    pub fn parse(input: &str) -> Result<Self, UriError> {
        let mut reference = Reference::parse(input)?;
        reference.path = remove_dot_segments(&reference.path);
        Self::from_reference(reference)
    }
    fn from_reference(reference: Reference) -> Result<Self, UriError> {
        let scheme = reference.scheme.clone().ok_or(UriError::Syntax)?;
        let (username, password, host, port) = if let Some(authority) = &reference.authority {
            let (userinfo, host, port) = split_authority(authority)?;
            let (username, password) = userinfo.split_once(':').unwrap_or((userinfo, ""));
            let port = port
                .filter(|port| !port.is_empty())
                .map(str::parse::<u16>)
                .transpose()
                .map_err(|_| UriError::Syntax)?;
            (
                username.to_owned(),
                password.to_owned(),
                host.to_owned(),
                port,
            )
        } else {
            (String::new(), String::new(), String::new(), None)
        };
        if matches!(scheme.as_str(), "http" | "https") && host.is_empty() {
            return Err(UriError::Syntax);
        }
        let port = port.or(match scheme.as_str() {
            "http" => Some(80),
            "https" => Some(443),
            _ => None,
        });
        let absolute_uri = reference.render();
        if absolute_uri.len() > MAX_URI_BYTES {
            return Err(UriError::Bounds);
        }
        Ok(Self {
            scheme,
            username,
            password,
            host,
            port,
            path: reference.path.clone(),
            query: reference.query.clone().unwrap_or_default(),
            fragment: reference.fragment.clone().unwrap_or_default(),
            absolute_uri,
            reference,
        })
    }
    pub fn combine(&self, relative: &str) -> Result<Self, UriError> {
        let mut target = Reference::parse(relative)?;
        let base = &self.reference;
        if target.scheme.is_none() {
            target.scheme.clone_from(&base.scheme);
            if target.authority.is_none() {
                target.authority.clone_from(&base.authority);
                if target.path.is_empty() {
                    target.path.clone_from(&base.path);
                    if target.query.is_none() {
                        target.query.clone_from(&base.query);
                    }
                } else if !target.path.starts_with('/') {
                    let prefix = if base.authority.is_some() && base.path.is_empty() {
                        "/"
                    } else {
                        base.path.rfind('/').map_or("", |i| &base.path[..=i])
                    };
                    target.path.insert_str(0, prefix);
                }
            }
        }
        target.path = remove_dot_segments(&target.path);
        Self::from_reference(target)
    }
}

fn form_component(input: &str) -> Result<String, UriError> {
    let mut bytes = input.bytes();
    let mut result = Vec::new();
    while let Some(byte) = bytes.next() {
        result.push(match byte {
            b'+' => b' ',
            b'%' => escaped(&[
                bytes.next().ok_or(UriError::Syntax)?,
                bytes.next().ok_or(UriError::Syntax)?,
            ])?,
            _ => byte,
        });
    }
    String::from_utf8(result).map_err(|_| UriError::Encoding)
}
/// Preserve the order and multiplicity of form entries, including empty values.
pub fn decode_form(input: &str) -> Result<Vec<(String, String)>, UriError> {
    if input.len() > MAX_URI_BYTES {
        return Err(UriError::Bounds);
    }
    input
        .strip_prefix('?')
        .unwrap_or(input)
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            Ok((form_component(name)?, form_component(value)?))
        })
        .collect()
}
