// SPDX-License-Identifier: GPL-3.0-or-later

//! Server authentication with the Basic scheme of RFC 7617 and the challenge
//! query. Bearer and other schemes are headers that the application supplies;
//! proxy authentication and the Windows integrated schemes are refused.

use super::websocket::base64_encode;
use super::{
    ERROR_INVALID_OPERATION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
    ERROR_WINHTTP_INCORRECT_HANDLE_STATE, MAX_WIDE_UNITS, MODULE, ServicesState, TransportPhase,
    TransportState, memory_fault, read_wide_string, request_transport,
};
use crate::imports::{ImportRegistry, ServiceStatus};
use std::sync::Arc;

// WINHTTP_AUTH_SCHEME_* and WINHTTP_AUTH_TARGET_* (Microsoft Learn,
// "Authentication in WinHTTP").
const SCHEMES: [(&str, u32); 5] = [
    ("Basic", SCHEME_BASIC),
    ("NTLM", 0x0000_0002),
    ("Passport", 0x0000_0004),
    ("Digest", 0x0000_0008),
    ("Negotiate", 0x0000_0010),
];
const SCHEME_BASIC: u32 = 0x0000_0001;
const TARGET_SERVER: u32 = 0;
const TARGET_PROXY: u32 = 1;

pub(super) fn basic(user: &str, password: &str) -> String {
    format!(
        "Basic {}",
        base64_encode(format!("{user}:{password}").as_bytes())
    )
}

/// Whether the response asks for server credentials.
pub(super) fn challenged(request: &TransportState) -> bool {
    request.phase == TransportPhase::Ready
        && request
            .response
            .as_ref()
            .is_some_and(|response| response.status == 401)
}

/// The recognised schemes of the `WWW-Authenticate` fields, and the first one.
fn challenges(headers: &[(String, String)]) -> (u32, u32) {
    let (mut all, mut first) = (0, 0);
    for (_, value) in headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("www-authenticate"))
    {
        // Challenges are comma separated, and so are their parameters; a
        // comma inside a quoted string separates neither.
        let mut quoted = false;
        let mut escaped = false;
        for part in value.split(|character| {
            let separator = character == ',' && !quoted;
            quoted ^= character == '"' && !escaped;
            escaped = quoted && character == '\\' && !escaped;
            separator
        }) {
            let token = part.split_whitespace().next().unwrap_or("");
            if let Some(&(_, bit)) = SCHEMES
                .iter()
                .find(|(name, _)| token.eq_ignore_ascii_case(name))
            {
                all |= bit;
                if first == 0 {
                    first = bit;
                }
            }
        }
    }
    (all, first)
}

pub(super) fn register(registry: &mut ImportRegistry, state: &Arc<ServicesState>) {
    let set = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "WinHttpSetCredentials",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let user = read_wide_string(memory, args.r9, MAX_WIDE_UNITS);
            let password = args.get(4, memory).map_err(memory_fault)?;
            let password = read_wide_string(memory, password, MAX_WIDE_UNITS);
            let parameters = args.get(5, memory).map_err(memory_fault)?;
            let result = (|| {
                match args.rdx as u32 {
                    TARGET_SERVER => {}
                    TARGET_PROXY => return Err(ERROR_NOT_SUPPORTED),
                    _ => return Err(ERROR_INVALID_PARAMETER),
                }
                let scheme = args.r8 as u32;
                if scheme != SCHEME_BASIC {
                    return Err(if SCHEMES.iter().any(|&(_, bit)| bit == scheme) {
                        ERROR_NOT_SUPPORTED
                    } else {
                        ERROR_INVALID_PARAMETER
                    });
                }
                let (user, password) = (user?, password?);
                // RFC 7617 section 2.
                if parameters != 0
                    || user.contains(':')
                    || user.chars().chain(password.chars()).any(char::is_control)
                {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                let handles = set.winhttp.lock().expect("WinHTTP handle table");
                let transport = request_transport(&handles, args.rcx)?;
                let mut request = transport.lock().expect("WinHTTP transport");
                if request.phase != TransportPhase::New && !challenged(&request) {
                    return Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
                }
                request.credentials = Some((user, password));
                Ok(())
            })();
            match result {
                Ok(()) => Ok(1),
                Err(error) => set.fail(cpu.gs_base, error, 0),
            }
        },
    );

    let query = Arc::clone(state);
    registry.register_with_status(
        MODULE,
        "WinHttpQueryAuthSchemes",
        ServiceStatus::Partial,
        move |args, cpu, memory| {
            let outputs = [args.rdx, args.r8, args.r9];
            let result = (|| {
                if outputs
                    .iter()
                    .any(|&output| output == 0 || !memory.can_write(output, 4))
                {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                let handles = query.winhttp.lock().expect("WinHTTP handle table");
                let transport = request_transport(&handles, args.rcx)?;
                let request = transport.lock().expect("WinHTTP transport");
                let Some(response) = request
                    .response
                    .as_ref()
                    .filter(|_| request.phase == TransportPhase::Ready)
                else {
                    return Err(ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
                };
                let (all, first) = if response.status == 401 {
                    challenges(&response.headers)
                } else {
                    (0, 0)
                };
                if all == 0 {
                    return Err(ERROR_INVALID_OPERATION);
                }
                Ok([all, first, TARGET_SERVER])
            })();
            match result {
                Ok(values) => {
                    for (output, value) in outputs.into_iter().zip(values) {
                        memory.write_u32(output, value).map_err(memory_fault)?;
                    }
                    Ok(1)
                }
                Err(error) => query.fail(cpu.gs_base, error, 0),
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_the_rfc_7617_examples() {
        assert_eq!(
            basic("Aladdin", "open sesame"),
            "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ=="
        );
        assert_eq!(basic("test", "123\u{a3}"), "Basic dGVzdDoxMjPCow==");
    }

    #[test]
    fn lists_challenge_schemes_in_order_of_appearance() {
        let headers = |values: &[&str]| -> Vec<(String, String)> {
            values
                .iter()
                .map(|value| ("WWW-Authenticate".to_owned(), (*value).to_owned()))
                .collect()
        };
        assert_eq!(
            challenges(&headers(&[
                "Newauth realm=\"a, Digest \\\"x\\\", b\", title=\"t\"",
                "Negotiate abc==, Basic realm=\"simple\"",
                "ntlm",
            ])),
            (0x13, 0x10)
        );
        assert_eq!(challenges(&headers(&["Bearer realm=\"x\""])), (0, 0));
        assert_eq!(challenges(&[]), (0, 0));
    }
}
