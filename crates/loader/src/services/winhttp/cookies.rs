// SPDX-License-Identifier: GPL-3.0-or-later

//! The session cookie jar: the storage and retrieval rules of RFC 6265
//! sections 5.1 to 5.4. Expiry is measured on the session clock. Cookies are
//! never written to disk, and there is no public suffix list: only loopback
//! origins are reachable.

use super::{http_days_from_civil, http_filetime_year, parse_http_date};
use std::net::IpAddr;

const MAX_COOKIES: usize = 64;
const MAX_COOKIE_BYTES: usize = 4096;
const TICKS_PER_SECOND: u64 = 10_000_000;

struct Cookie {
    name: String,
    value: String,
    domain: String,
    /// Set without a Domain attribute: only the exact host receives it.
    host_only: bool,
    path: String,
    secure: bool,
    /// FILETIME at which the cookie stops being sent; `None` lasts as long
    /// as the session.
    expires: Option<u64>,
}

/// Cookies in creation order.
#[derive(Default)]
pub(super) struct CookieJar {
    cookies: Vec<Cookie>,
}

/// RFC 6265 section 5.1.3.
fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain
        || (host.parse::<IpAddr>().is_err()
            && host
                .strip_suffix(domain)
                .is_some_and(|rest| rest.ends_with('.')))
}

/// RFC 6265 section 5.1.4.
fn path_matches(request: &str, path: &str) -> bool {
    request
        .strip_prefix(path)
        .is_some_and(|rest| rest.is_empty() || path.ends_with('/') || rest.starts_with('/'))
}

/// The directory of the request path (RFC 6265 section 5.1.4).
fn default_path(request: &str) -> &str {
    match request.rfind('/') {
        Some(index) if index > 0 && request.starts_with('/') => &request[..index],
        _ => "/",
    }
}

fn filetime_of(text: &str, now: u64) -> Option<u64> {
    const DAYS_1601_TO_1970: i64 = 134_774;
    let time = parse_http_date(text, http_filetime_year(now)?)?;
    let days = http_days_from_civil(time.year, time.month, time.day) + DAYS_1601_TO_1970;
    let seconds = days * 86_400
        + i64::from(time.hour) * 3600
        + i64::from(time.minute) * 60
        + i64::from(time.second);
    // A date before 1601 is as expired as one at its start.
    Some(
        u64::try_from(seconds)
            .unwrap_or(0)
            .saturating_mul(TICKS_PER_SECOND),
    )
}

fn trim(text: &str) -> &str {
    text.trim_matches([' ', '\t'])
}

impl CookieJar {
    /// Apply one `Set-Cookie` value received for `path` on `host`. A value
    /// that the rules reject is ignored, as RFC 6265 requires.
    pub(super) fn store(&mut self, host: &str, path: &str, header: &str, now: u64) {
        let host = host.to_ascii_lowercase();
        let mut parts = header.split(';');
        let Some((name, value)) = parts.next().and_then(|pair| pair.split_once('=')) else {
            return;
        };
        let (name, value) = (trim(name), trim(value));
        if name.is_empty() || name.len() + value.len() > MAX_COOKIE_BYTES {
            return;
        }
        let mut cookie = Cookie {
            name: name.to_owned(),
            value: value.to_owned(),
            domain: host.clone(),
            host_only: true,
            path: default_path(path).to_owned(),
            secure: false,
            expires: None,
        };
        let mut max_age = false;
        for attribute in parts {
            let (key, value) = attribute.split_once('=').unwrap_or((attribute, ""));
            let (key, value) = (trim(key), trim(value));
            if key.eq_ignore_ascii_case("domain") && !value.is_empty() {
                let domain = value
                    .strip_prefix('.')
                    .unwrap_or(value)
                    .to_ascii_lowercase();
                if !domain_matches(&host, &domain) {
                    return;
                }
                cookie.host_only = false;
                cookie.domain = domain;
            } else if key.eq_ignore_ascii_case("path") && value.starts_with('/') {
                cookie.path = value.to_owned();
            } else if key.eq_ignore_ascii_case("secure") {
                cookie.secure = true;
            } else if key.eq_ignore_ascii_case("max-age") {
                if let Ok(seconds) = value.parse::<i64>() {
                    max_age = true;
                    cookie.expires = Some(match u64::try_from(seconds) {
                        Ok(seconds) if seconds > 0 => {
                            now.saturating_add(seconds.saturating_mul(TICKS_PER_SECOND))
                        }
                        _ => 0,
                    });
                }
            } else if key.eq_ignore_ascii_case("expires")
                && !max_age
                && let Some(expires) = filetime_of(value, now)
            {
                cookie.expires = Some(expires);
            }
        }
        let existing = self.cookies.iter().position(|held| {
            held.name == cookie.name && held.domain == cookie.domain && held.path == cookie.path
        });
        let expired = cookie.expires.is_some_and(|expires| expires <= now);
        match existing {
            Some(index) if expired => {
                self.cookies.remove(index);
            }
            // A replacement keeps the creation order of the original.
            Some(index) => self.cookies[index] = cookie,
            None if expired => {}
            None => {
                if self.cookies.len() >= MAX_COOKIES {
                    self.cookies.remove(0);
                }
                self.cookies.push(cookie);
            }
        }
    }

    /// The `Cookie` value for a request: longer paths first, then older
    /// cookies first.
    pub(super) fn header(
        &mut self,
        host: &str,
        path: &str,
        secure: bool,
        now: u64,
    ) -> Option<String> {
        let host = host.to_ascii_lowercase();
        self.cookies
            .retain(|cookie| cookie.expires.is_none_or(|expires| expires > now));
        let path = path.split(['?', '#']).next().unwrap_or("/");
        let mut matching: Vec<_> = self
            .cookies
            .iter()
            .filter(|cookie| {
                (if cookie.host_only {
                    host == cookie.domain
                } else {
                    domain_matches(&host, &cookie.domain)
                }) && path_matches(path, &cookie.path)
                    && (secure || !cookie.secure)
            })
            .collect();
        matching.sort_by_key(|cookie| std::cmp::Reverse(cookie.path.len()));
        (!matching.is_empty()).then(|| {
            matching
                .iter()
                .map(|cookie| format!("{}={}", cookie.name, cookie.value))
                .collect::<Vec<_>>()
                .join("; ")
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-05 00:00:00 UTC.
    const NOW: u64 = 116_444_736_000_000_000 + 1_796_428_800 * TICKS_PER_SECOND;

    fn jar(host: &str, path: &str, headers: &[&str]) -> CookieJar {
        let mut jar = CookieJar::default();
        for header in headers {
            jar.store(host, path, header, NOW);
        }
        jar
    }

    #[test]
    fn sends_longer_paths_first_and_replaces_by_name_domain_and_path() {
        let mut jar = jar(
            "localhost",
            "/app/page",
            &["a=1; Path=/", "b=2", "c=3; path=/app/page", "a=4; Path=/"],
        );
        assert_eq!(
            jar.header("LOCALHOST", "/app/page?x=/y", false, NOW)
                .unwrap(),
            "c=3; b=2; a=4"
        );
        // The default path of "b" is the directory "/app".
        assert_eq!(
            jar.header("localhost", "/app", false, NOW).unwrap(),
            "b=2; a=4"
        );
        assert_eq!(
            jar.header("localhost", "/apple", false, NOW).unwrap(),
            "a=4"
        );
        assert_eq!(jar.header("127.0.0.1", "/app", false, NOW), None);
    }

    #[test]
    fn honours_secure_and_domain_attributes() {
        let mut jar = jar(
            "api.example.test",
            "/",
            &[
                "s=1; Secure",
                "d=2; Domain=.example.test",
                "other=3; Domain=another.test",
                "=nameless",
                "no-pair",
            ],
        );
        assert_eq!(
            jar.header("api.example.test", "/", false, NOW).unwrap(),
            "d=2"
        );
        assert_eq!(
            jar.header("api.example.test", "/", true, NOW).unwrap(),
            "s=1; d=2"
        );
        assert_eq!(
            jar.header("www.example.test", "/", true, NOW).unwrap(),
            "d=2"
        );
        assert_eq!(jar.header("another.test", "/", true, NOW), None);
        // An address never domain-matches by suffix.
        assert!(!domain_matches("127.0.0.1", "0.0.1"));
    }

    #[test]
    fn expires_on_the_session_clock_with_max_age_first() {
        let mut jar = jar(
            "localhost",
            "/",
            &[
                "age=1; Max-Age=10; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
                "date=2; Expires=Sat, 05 Dec 2026 00:00:05 GMT",
                "past=3; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
                "bad=4; Max-Age=soon; Expires=nonsense",
            ],
        );
        assert_eq!(
            jar.header("localhost", "/", false, NOW).unwrap(),
            "age=1; date=2; bad=4"
        );
        let later = NOW + 5 * TICKS_PER_SECOND;
        assert_eq!(
            jar.header("localhost", "/", false, later).unwrap(),
            "age=1; bad=4"
        );
        jar.store("localhost", "/", "bad=; Max-Age=0", later);
        assert_eq!(
            jar.header("localhost", "/", false, NOW + 10 * TICKS_PER_SECOND),
            None
        );
    }

    #[test]
    fn bounds_the_number_and_size_of_cookies() {
        let mut jar = CookieJar::default();
        for index in 0..=MAX_COOKIES {
            jar.store("localhost", "/", &format!("n{index}=v"), NOW);
        }
        jar.store(
            "localhost",
            "/",
            &format!("big={}", "v".repeat(MAX_COOKIE_BYTES)),
            NOW,
        );
        let header = jar.header("localhost", "/", false, NOW).unwrap();
        assert_eq!(header.split("; ").count(), MAX_COOKIES);
        assert!(header.starts_with("n1=v; ") && !header.contains("big="));
    }
}
