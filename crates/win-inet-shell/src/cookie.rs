// SPDX-License-Identifier: GPL-3.0-or-later

//! Cookies from RFC 6265: `Set-Cookie` parsing, a bounded jar, and the
//! `Cookie` request header.
//!
//! The jar rejects an over-broad `Domain` using a small built-in list of
//! common public suffixes. That is deliberately narrower than the Public Suffix
//! List: it refuses a suffix-only domain and an obvious two-label suffix such
//! as `co.uk`, but it is not a claim of complete Public Suffix List coverage.

use crate::url::Url;
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

pub const MAX_COOKIES: usize = 3_000;
pub const MAX_COOKIE_BYTES: usize = 4_096;
const MAX_ATTRIBUTES: usize = 32;

/// Two-label public suffixes this synthetic runtime refuses as cookie
/// domains. A real Public Suffix List is outside this crate's clean-room
/// inputs; the list only prevents the widest misuse, and is documented as a
/// heuristic in `docs/runtime/wininet.md`.
const NAIVE_PUBLIC_SUFFIXES: &[&str] = &[
    "co.uk", "org.uk", "ac.uk", "gov.uk", "net.uk", "com.au", "net.au", "org.au", "edu.au",
    "gov.au", "co.jp", "or.jp", "ne.jp", "ac.jp", "go.jp", "co.nz", "org.nz", "net.nz", "govt.nz",
    "com.br", "net.br", "org.br", "com.cn", "net.cn", "org.cn", "gov.cn", "com.hk", "org.hk",
    "net.hk", "com.sg", "org.sg", "net.sg", "com.mx", "org.mx", "com.tr", "org.tr", "co.za",
    "org.za", "com.ru", "org.ru", "net.ru", "co.in", "org.in", "net.in", "com.tw", "org.tw",
    "net.tw",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SameSite {
    Strict,
    #[default]
    Lax,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieError {
    NoPair,
    EmptyName,
    InvalidName,
    TooLong,
    InvalidDomain,
    PublicSuffix,
    DomainMismatch,
    TooManyCookies,
}

impl fmt::Display for CookieError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NoPair => "Set-Cookie has no name=value pair",
            Self::EmptyName => "cookie has an empty name",
            Self::InvalidName => "cookie name is not a token",
            Self::TooLong => "cookie exceeds the bounded size",
            Self::InvalidDomain => "cookie domain is invalid",
            Self::PublicSuffix => "cookie domain is a public suffix",
            Self::DomainMismatch => "cookie domain does not cover the request host",
            Self::TooManyCookies => "cookie jar is full",
        })
    }
}

impl std::error::Error for CookieError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Lower-case, without a leading dot.
    pub domain: String,
    pub path: String,
    /// `None` is a session cookie.
    pub expires_unix: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    /// True when the server sent no Domain attribute; the cookie then only
    /// matches the exact request host.
    pub host_only: bool,
    /// Monotonic order of first creation. A replacement keeps the original.
    pub creation: u64,
}

impl Cookie {
    pub fn is_expired(&self, now_unix: i64) -> bool {
        self.expires_unix
            .is_some_and(|deadline| deadline <= now_unix)
    }

    pub fn domain_matches(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if self.host_only {
            return host == self.domain;
        }
        domain_match(&host, &self.domain)
    }

    pub fn path_matches(&self, request_path: &str) -> bool {
        path_match(request_path, &self.path)
    }
}

/// RFC 6265 section 5.1.3.
pub fn domain_match(host: &str, domain: &str) -> bool {
    if host.eq_ignore_ascii_case(domain) {
        return true;
    }
    if host.parse::<Ipv4Addr>().is_ok() || host.parse::<Ipv6Addr>().is_ok() {
        return false;
    }
    host.len() > domain.len()
        && host.ends_with(domain)
        && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
}

/// RFC 6265 section 5.1.4.
pub fn path_match(request_path: &str, cookie_path: &str) -> bool {
    if request_path == cookie_path {
        return true;
    }
    request_path.starts_with(cookie_path)
        && (cookie_path.ends_with('/')
            || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/'))
}

/// RFC 6265 section 5.1.4 default-path algorithm.
pub fn default_path(request_path: &str) -> String {
    if request_path.is_empty() || !request_path.starts_with('/') {
        return "/".into();
    }
    match request_path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(at) => request_path[..at].to_string(),
    }
}

fn is_token(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
}

fn is_public_suffix(domain: &str) -> bool {
    let domain = domain.trim_end_matches('.');
    if domain.is_empty() {
        return true;
    }
    if domain.parse::<Ipv4Addr>().is_ok() || domain.parse::<Ipv6Addr>().is_ok() {
        return true;
    }
    if !domain.contains('.') {
        return true;
    }
    NAIVE_PUBLIC_SUFFIXES
        .iter()
        .any(|suffix| domain.eq_ignore_ascii_case(suffix))
}

fn parse_max_age(text: &str) -> Option<i64> {
    if text.is_empty() {
        return None;
    }
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    // Saturate at ten significant digits: the win32 time range is far below
    // that, and the parser never overflows.
    let mut value = 0i64;
    for digit in digits.bytes().take(18) {
        value = value
            .saturating_mul(10)
            .saturating_add(i64::from(digit - b'0'));
    }
    Some(if negative { -value } else { value })
}

/// Parse the three cookie date forms of RFC 6265 section 5.1.1.
pub fn parse_cookie_date(text: &str) -> Option<i64> {
    let cleaned = text.replace(',', " ");
    let tokens: Vec<&str> = cleaned.split_whitespace().collect();
    let (day, month, year, time) = match tokens.as_slice() {
        // Wdy, DD Mon YYYY HH:MM:SS GMT
        [_, day, month, year, time, zone] if zone.eq_ignore_ascii_case("GMT") => {
            (*day, *month, *year, *time)
        }
        // Wdy, DD-Mon-YY HH:MM:SS GMT
        [_, date, time, zone] if zone.eq_ignore_ascii_case("GMT") => {
            let (day, month, year) = split_dashed_date(date)?;
            (day, month, year, *time)
        }
        // Wdy Mon DD HH:MM:SS YYYY
        [_, month, day, time, year] => (*day, *month, *year, *time),
        _ => return None,
    };
    if day.len() > 2 || day.is_empty() || year.is_empty() {
        return None;
    }
    let day: u32 = day.parse().ok()?;
    let month = match month.to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let year: i64 = match year.len() {
        2 => {
            let short: i64 = year.parse().ok()?;
            if short < 70 {
                2000 + short
            } else {
                1900 + short
            }
        }
        4 => year.parse().ok()?,
        _ => return None,
    };
    if !(1601..=9999).contains(&year) {
        return None;
    }
    let mut clock = time.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next()?.parse().ok()?;
    if clock.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    if day == 0 || day > days_in_month(year, month) {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

fn split_dashed_date(text: &str) -> Option<(&str, &str, &str)> {
    let mut parts = text.split('-');
    let day = parts.next()?;
    let month = parts.next()?;
    let year = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some((day, month, year))
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => 31,
    }
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// civil-from-days inverse, written here from the published algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month = i64::from(month);
    let day_of_year = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// A parsed `Set-Cookie` attribute set, before jar policy is applied.
#[derive(Debug, Clone, Default)]
pub struct SetCookie {
    pub name: String,
    pub value: String,
    pub expires_unix: Option<i64>,
    pub max_age_seconds: Option<i64>,
    pub domain: Option<String>,
    pub path: Option<String>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: Option<SameSite>,
}

/// Parse one `Set-Cookie` header value. Attributes with unknown names are
/// ignored, as RFC 6265 documents.
pub fn parse_set_cookie(header: &str) -> Result<SetCookie, CookieError> {
    if header.len() > MAX_COOKIE_BYTES {
        return Err(CookieError::TooLong);
    }
    let mut pieces = header.split(';');
    let pair = pieces.next().ok_or(CookieError::NoPair)?;
    let (name, value) = pair.split_once('=').ok_or(CookieError::NoPair)?;
    let name = name.trim();
    let value = value.trim();
    if name.is_empty() {
        return Err(CookieError::EmptyName);
    }
    if !is_token(name) {
        return Err(CookieError::InvalidName);
    }
    let mut cookie = SetCookie {
        name: name.to_string(),
        value: value.to_string(),
        ..SetCookie::default()
    };
    for _ in 0..MAX_ATTRIBUTES {
        let Some(attribute) = pieces.next() else {
            break;
        };
        let (key, raw_value) = match attribute.split_once('=') {
            Some((key, value)) => (key.trim(), Some(value.trim())),
            None => (attribute.trim(), None),
        };
        match key.to_ascii_lowercase().as_str() {
            "expires" => {
                if let Some(value) = raw_value {
                    cookie.expires_unix = parse_cookie_date(value);
                }
            }
            "max-age" => {
                if let Some(value) = raw_value {
                    cookie.max_age_seconds = parse_max_age(value);
                }
            }
            "domain" => {
                if let Some(value) = raw_value {
                    let domain = value
                        .trim_start_matches('.')
                        .trim_end_matches('.')
                        .to_ascii_lowercase();
                    cookie.domain = (!domain.is_empty()).then_some(domain);
                }
            }
            "path" => {
                if let Some(value) = raw_value
                    && value.starts_with('/')
                {
                    cookie.path = Some(value.to_string());
                }
            }
            "secure" => cookie.secure = true,
            "httponly" => cookie.http_only = true,
            "samesite" => {
                cookie.same_site = match raw_value.map(str::to_ascii_lowercase).as_deref() {
                    Some("strict") => Some(SameSite::Strict),
                    Some("lax") => Some(SameSite::Lax),
                    Some("none") => Some(SameSite::None),
                    _ => None,
                };
            }
            _ => {}
        }
    }
    Ok(cookie)
}

/// A bounded cookie jar. Expiry is passed in by the caller; the jar never
/// reads the host clock.
#[derive(Debug, Clone)]
pub struct CookieJar {
    max_cookies: usize,
    cookies: Vec<Cookie>,
    next_creation: u64,
}

impl Default for CookieJar {
    fn default() -> Self {
        Self::new(MAX_COOKIES)
    }
}

impl CookieJar {
    pub fn new(max_cookies: usize) -> Self {
        Self {
            max_cookies: max_cookies.min(MAX_COOKIES),
            cookies: Vec::new(),
            next_creation: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    pub fn cookies(&self) -> &[Cookie] {
        &self.cookies
    }

    pub fn clear(&mut self) {
        self.cookies.clear();
    }

    pub fn remove_expired(&mut self, now_unix: i64) -> usize {
        let before = self.cookies.len();
        self.cookies.retain(|cookie| !cookie.is_expired(now_unix));
        before - self.cookies.len()
    }

    /// Apply one `Set-Cookie` header from `request`. A cookie with the same
    /// domain, path and name replaces the earlier one and keeps its creation
    /// order, exactly as RFC 6265 section 5.3 step 11.3 documents.
    pub fn set_from_response(
        &mut self,
        request: &Url,
        header: &str,
        now_unix: i64,
    ) -> Result<(), CookieError> {
        let parsed = parse_set_cookie(header)?;
        let host = request
            .host
            .as_deref()
            .ok_or(CookieError::InvalidDomain)?
            .to_ascii_lowercase();
        let (domain, host_only) = match &parsed.domain {
            Some(domain) => {
                if is_public_suffix(domain) {
                    return Err(CookieError::PublicSuffix);
                }
                if host.parse::<Ipv4Addr>().is_ok() || host.parse::<Ipv6Addr>().is_ok() {
                    return Err(CookieError::DomainMismatch);
                }
                if !domain_match(&host, domain) {
                    return Err(CookieError::DomainMismatch);
                }
                (domain.clone(), false)
            }
            None => (host, true),
        };
        let path = parsed
            .path
            .clone()
            .unwrap_or_else(|| default_path(&request.path));
        let expires_unix = match parsed.max_age_seconds {
            Some(seconds) => Some(now_unix.saturating_add(seconds)),
            None => parsed.expires_unix,
        };
        let expired = expires_unix.is_some_and(|deadline| deadline <= now_unix);
        let existing = self.cookies.iter().position(|cookie| {
            cookie.name == parsed.name && cookie.domain == domain && cookie.path == path
        });
        if expired {
            if let Some(index) = existing {
                self.cookies.remove(index);
            }
            return Ok(());
        }
        if let Some(index) = existing {
            let creation = self.cookies[index].creation;
            self.cookies[index] = Cookie {
                name: parsed.name,
                value: parsed.value,
                domain,
                path,
                expires_unix,
                secure: parsed.secure,
                http_only: parsed.http_only,
                same_site: parsed.same_site.unwrap_or_default(),
                host_only,
                creation,
            };
            return Ok(());
        }
        if self.cookies.len() >= self.max_cookies {
            // Evict the oldest session cookie; a persistent cookie with a
            // live deadline is more valuable and is kept when possible.
            let victim = self
                .cookies
                .iter()
                .enumerate()
                .filter(|(_, cookie)| cookie.expires_unix.is_none())
                .min_by_key(|(_, cookie)| cookie.creation)
                .map(|(index, _)| index)
                .or_else(|| {
                    self.cookies
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, cookie)| cookie.creation)
                        .map(|(index, _)| index)
                })
                .ok_or(CookieError::TooManyCookies)?;
            self.cookies.remove(victim);
        }
        let creation = self.next_creation;
        self.next_creation = self.next_creation.saturating_add(1);
        self.cookies.push(Cookie {
            name: parsed.name,
            value: parsed.value,
            domain,
            path,
            expires_unix,
            secure: parsed.secure,
            http_only: parsed.http_only,
            same_site: parsed.same_site.unwrap_or_default(),
            host_only,
            creation,
        });
        Ok(())
    }

    /// The RFC 6265 section 5.4 `Cookie` header for one request. Cookies are
    /// ordered by descending path length and then by ascending creation order.
    pub fn cookie_header(&self, request: &Url, now_unix: i64) -> String {
        let Some(host) = request.host.as_deref() else {
            return String::new();
        };
        let secure = request.scheme.eq_ignore_ascii_case("https");
        let mut selected: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|cookie| !cookie.is_expired(now_unix))
            .filter(|cookie| cookie.domain_matches(host))
            .filter(|cookie| cookie.path_matches(&request.path))
            .filter(|cookie| !cookie.secure || secure)
            .collect();
        selected.sort_by(|left, right| {
            right
                .path
                .len()
                .cmp(&left.path.len())
                .then(left.creation.cmp(&right.creation))
        });
        selected
            .iter()
            .map(|cookie| format!("{}={}", cookie.name, cookie.value))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Query one cookie by name for `InternetGetCookieEx`.
    pub fn find(&self, request: &Url, name: &str, now_unix: i64) -> Option<&Cookie> {
        let host = request.host.as_deref()?;
        self.cookies.iter().find(|cookie| {
            cookie.name == name
                && !cookie.is_expired(now_unix)
                && cookie.domain_matches(host)
                && cookie.path_matches(&request.path)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::url::parse;

    const NOW: i64 = 1_700_000_000;

    #[test]
    fn parses_the_three_documented_date_forms() {
        let imf = parse_cookie_date("Sun, 06 Nov 1994 08:49:37 GMT").unwrap();
        assert_eq!(imf, 784_111_777);
        assert_eq!(
            parse_cookie_date("Sunday, 06-Nov-94 08:49:37 GMT").unwrap(),
            imf
        );
        assert_eq!(parse_cookie_date("Sun Nov  6 08:49:37 1994").unwrap(), imf);
        assert_eq!(parse_cookie_date("Sun, 31 Feb 1994 08:49:37 GMT"), None);
        assert_eq!(parse_cookie_date("Sun, 06 Nov 1994 24:00:00 GMT"), None);
        assert_eq!(parse_cookie_date("not a date"), None);
    }

    #[test]
    fn default_path_and_path_match_follow_the_spec() {
        assert_eq!(default_path("/a/b/c"), "/a/b");
        assert_eq!(default_path("/a"), "/");
        assert_eq!(default_path(""), "/");
        assert_eq!(default_path("relative"), "/");
        assert!(path_match("/a/b", "/a"));
        assert!(path_match("/a", "/a"));
        assert!(!path_match("/ab", "/a"));
        assert!(path_match("/a/b", "/a/"));
        assert!(!path_match("/a", "/a/"));
    }

    #[test]
    fn host_only_and_domain_cookies_are_kept_apart() {
        let mut jar = CookieJar::default();
        let request = parse("http://www.example.com/dir/page").unwrap();
        jar.set_from_response(&request, "a=1; Path=/", NOW).unwrap();
        jar.set_from_response(&request, "b=2; Domain=example.com; Path=/", NOW)
            .unwrap();
        assert_eq!(jar.cookie_header(&request, NOW), "a=1; b=2");
        let sibling = parse("http://api.example.com/dir").unwrap();
        assert_eq!(jar.cookie_header(&sibling, NOW), "b=2");
        let upper = parse("http://WWW.EXAMPLE.COM/").unwrap();
        assert_eq!(jar.cookie_header(&upper, NOW), "a=1; b=2");
    }

    #[test]
    fn rejects_public_suffixes_and_foreign_domains() {
        let mut jar = CookieJar::default();
        let request = parse("http://www.example.com/").unwrap();
        assert_eq!(
            jar.set_from_response(&request, "a=1; Domain=com", NOW),
            Err(CookieError::PublicSuffix)
        );
        assert_eq!(
            jar.set_from_response(&request, "a=1; Domain=co.uk", NOW),
            Err(CookieError::PublicSuffix)
        );
        assert_eq!(
            jar.set_from_response(&request, "a=1; Domain=example.net", NOW),
            Err(CookieError::DomainMismatch)
        );
        assert_eq!(
            jar.set_from_response(&request, "bad name=1", NOW),
            Err(CookieError::InvalidName)
        );
        assert_eq!(
            jar.set_from_response(&request, "no-pair", NOW),
            Err(CookieError::NoPair)
        );
    }

    #[test]
    fn max_age_wins_over_expires_and_zero_deletes() {
        let mut jar = CookieJar::default();
        let request = parse("http://example.com/").unwrap();
        jar.set_from_response(
            &request,
            "k=v; Expires=Wed, 09 Jun 2100 10:18:14 GMT; Max-Age=60",
            NOW,
        )
        .unwrap();
        assert_eq!(jar.cookies()[0].expires_unix, Some(NOW + 60));
        assert_eq!(jar.cookie_header(&request, NOW + 59), "k=v");
        assert_eq!(jar.cookie_header(&request, NOW + 60), "");
        jar.set_from_response(&request, "k=v2", NOW).unwrap();
        jar.set_from_response(&request, "k=gone; Max-Age=0", NOW)
            .unwrap();
        assert!(jar.is_empty());
    }

    #[test]
    fn selection_orders_by_path_length_then_creation() {
        let mut jar = CookieJar::default();
        let request = parse("http://example.com/a/b").unwrap();
        jar.set_from_response(&request, "deep=1; Path=/a/b", NOW)
            .unwrap();
        jar.set_from_response(&request, "root=1; Path=/", NOW)
            .unwrap();
        jar.set_from_response(&request, "mid=1; Path=/a", NOW)
            .unwrap();
        jar.set_from_response(&request, "root=2; Path=/", NOW)
            .unwrap();
        assert_eq!(jar.cookie_header(&request, NOW), "deep=1; mid=1; root=2");
    }

    #[test]
    fn secure_cookies_only_leave_over_https() {
        let mut jar = CookieJar::default();
        let plain = parse("http://example.com/").unwrap();
        let secure = parse("https://example.com/").unwrap();
        jar.set_from_response(&plain, "s=1; Secure; Path=/", NOW)
            .unwrap();
        assert_eq!(jar.cookie_header(&plain, NOW), "");
        assert_eq!(jar.cookie_header(&secure, NOW), "s=1");
        let cookie = jar.find(&secure, "s", NOW).unwrap();
        assert!(cookie.secure);
    }

    #[test]
    fn the_jar_is_bounded_and_evicts_session_cookies_first() {
        let mut jar = CookieJar::new(2);
        let request = parse("http://example.com/").unwrap();
        jar.set_from_response(&request, "persist=1; Max-Age=3600", NOW)
            .unwrap();
        jar.set_from_response(&request, "session=1", NOW).unwrap();
        jar.set_from_response(&request, "new=1", NOW).unwrap();
        assert_eq!(jar.len(), 2);
        assert!(jar.find(&request, "persist", NOW).is_some());
        assert!(jar.find(&request, "session", NOW).is_none());
    }
}
