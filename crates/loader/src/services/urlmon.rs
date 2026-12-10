// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded `urlmon.dll` URL, MIME and download services.
//!
//! Implemented: `FindMimeFromData`, `IsValidURL`, `CoInternetParseUrl`,
//! `CoInternetCombineUrl`, `CoInternetCompareUrl`, `ObtainUserAgentString`,
//! `URLDownloadToFileA/W` and `URLDownloadToCacheFileA/W`. Downloads support
//! `file://` through the synthetic VFS and cleartext loopback HTTP through the
//! `wininet` transport. `IBindStatusCallback` is not invoked, and `file://`
//! downloads accept only local paths.
//!
//! Monikers, `IStream`, the security and zone managers, `CoInternetCombineIUri`
//! and `IUri` are not implemented; their entry points return `E_NOTIMPL`.

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, MemoryError};
use xenora_win_inet_shell::mime::find_mime_from_data as sniff_mime;
use xenora_win_inet_shell::url::{Url, UrlError, combine_url, percent_decode_utf8};

const S_OK: u64 = 0;
const S_FALSE: u64 = 1;
const E_NOTIMPL: u64 = 0x8000_4001;
const E_INVALIDARG: u64 = 0x8007_0057;
const E_POINTER: u64 = 0x8000_4003;
const E_OUTOFMEMORY: u64 = 0x8007_000E;
const INET_E_RESOURCE_NOT_FOUND: u64 = 0x800C_0005;
const INET_E_DOWNLOAD_FAILURE: u64 = 0x800C_0008;
const MAX_BUFFER: usize = 1024 * 1024;
const MAX_URL: usize = 32_768;
const USER_AGENT: &str = "Xenora/0.1";

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

fn hresult(code: u32) -> u64 {
    u64::from(0x8007_0000u32 | (code & 0xFFFF))
}

fn read_wide(memory: &GuestMemory, address: u64, limit: usize) -> Result<String, u32> {
    if address == 0 {
        return Ok(String::new());
    }
    let mut units = Vec::new();
    for index in 0..limit {
        let unit = memory
            .read_u16(address + 2 * index as u64)
            .map_err(|_| 87u32)?;
        if unit == 0 {
            return String::from_utf16(&units).map_err(|_| 87);
        }
        units.push(unit);
    }
    Err(87)
}

fn read_narrow(memory: &GuestMemory, address: u64, limit: usize) -> Result<String, u32> {
    if address == 0 {
        return Ok(String::new());
    }
    let mut bytes = Vec::new();
    for index in 0..limit {
        let byte = memory.read_u8(address + index as u64).map_err(|_| 87u32)?;
        if byte == 0 {
            return Ok(String::from_utf8_lossy(&bytes).into_owned());
        }
        bytes.push(byte);
    }
    Err(87)
}

fn read_text(memory: &GuestMemory, address: u64, wide: bool) -> Result<String, u32> {
    if wide {
        read_wide(memory, address, MAX_URL)
    } else {
        read_narrow(memory, address, MAX_URL)
    }
}

fn parse_guest_url(memory: &GuestMemory, address: u64, wide: bool) -> Result<Url, u64> {
    let text = read_text(memory, address, wide).map_err(|_| E_INVALIDARG)?;
    xenora_win_inet_shell::url::parse(&text).map_err(|error| match error {
        UrlError::UnsupportedScheme => hresult(12006),
        _ => hresult(12005),
    })
}

fn file_path(url: &Url) -> Option<String> {
    if !url.scheme.eq_ignore_ascii_case("file") {
        return None;
    }
    let path = percent_decode_utf8(&url.path).ok()?;
    let path = path.replace('/', "\\");
    Some(path.strip_prefix('\\').unwrap_or(&path).to_string())
}

fn task_string(state: &ServicesState, memory: &mut GuestMemory, text: &str, wide: bool) -> u64 {
    let bytes = if wide {
        let mut bytes = Vec::new();
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
        bytes
    } else {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        bytes
    };
    let Some(heap) = super::com::task_heap(state, memory) else {
        return 0;
    };
    let Ok(address) = memory.map_heap_allocation(heap, bytes.len()) else {
        return 0;
    };
    if memory.write_bytes(address, &bytes).is_err() {
        return 0;
    }
    address
}

/// Copy `text` into a guest buffer with Win32 character capacity semantics.
/// Returns `S_OK`, `S_FALSE` for a null buffer, or `E_POINTER`/insufficient
/// buffer. `length` is the in/out character count.
fn copy_string(
    memory: &mut GuestMemory,
    text: &str,
    buffer: u64,
    capacity: u32,
    length: u64,
    wide: bool,
) -> u64 {
    let needed = if wide {
        text.encode_utf16().count() + 1
    } else {
        text.len() + 1
    };
    if buffer == 0 {
        if length != 0 {
            let _ = memory.write_u32(length, needed as u32);
        }
        return S_FALSE;
    }
    if (capacity as usize) < needed {
        if length != 0 {
            let _ = memory.write_u32(length, needed as u32);
        }
        return S_FALSE;
    }
    if wide {
        let mut bytes = Vec::with_capacity(needed * 2);
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
        if memory.write_bytes(buffer, &bytes).is_err() {
            return E_POINTER;
        }
    } else {
        let mut bytes = text.as_bytes().to_vec();
        bytes.push(0);
        if memory.write_bytes(buffer, &bytes).is_err() {
            return E_POINTER;
        }
    }
    if length != 0 {
        let _ = memory.write_u32(length, needed as u32);
    }
    S_OK
}

fn parse_part(url: &Url, part: u32) -> Option<String> {
    match part {
        0 => Some(url.scheme.clone()),
        1 => url.host.clone(),
        2 => Some(url.effective_port().to_string()),
        3 => {
            let user = url.user.clone().unwrap_or_default();
            let password = url.password.clone().unwrap_or_default();
            Some(if password.is_empty() {
                user
            } else {
                format!("{user}:{password}")
            })
        }
        4 => Some(url.path.clone()),
        5 => Some(url.query.clone().unwrap_or_default()),
        6 => Some(url.fragment.clone().unwrap_or_default()),
        7 => url.to_canonical_string().ok(),
        8 => url.password.clone(),
        9 => Some(url.default_port().to_string()),
        10 => url.user.clone(),
        _ => None,
    }
}

fn download_to(
    state: &ServicesState,
    memory: &mut GuestMemory,
    source: u64,
    target: u64,
    wide: bool,
) -> Result<(), u64> {
    let url = parse_guest_url(memory, source, wide)?;
    let path = read_text(memory, target, wide).map_err(|_| E_INVALIDARG)?;
    if path.is_empty() {
        return Err(E_INVALIDARG);
    }
    let body = if let Some(source_path) = file_path(&url) {
        state
            .file_contents(&source_path)
            .ok_or(INET_E_RESOURCE_NOT_FOUND)?
    } else if url.scheme.eq_ignore_ascii_case("http") {
        super::wininet::download_guest(state, &url).map_err(|_| INET_E_DOWNLOAD_FAILURE)?
    } else {
        return Err(INET_E_DOWNLOAD_FAILURE);
    };
    if body.len() > MAX_BUFFER {
        return Err(E_OUTOFMEMORY);
    }
    if !state.write_drive_file(&path, &body) {
        return Err(INET_E_DOWNLOAD_FAILURE);
    }
    Ok(())
}

fn cache_path(url: &Url) -> String {
    let text = url.to_canonical_string().unwrap_or_default();
    let mut hash = 0x811C_9DC5u32;
    for byte in text.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("C:\\Users\\Guest\\AppData\\Local\\Microsoft\\Windows\\INetCache\\{hash:08X}.cache")
}

/// Implementations behind the generated adapters. Each function reads the
/// documented Win64 arguments and keeps the behaviour of the direct
/// registration it replaces.
#[allow(clippy::too_many_arguments)]
pub(crate) mod handlers {
    use super::*;
    use crate::runtime::ServiceContext;

    pub(crate) fn find_mime_from_data(
        context: &mut ServiceContext<'_>,
        _bind_ctx: u64,
        _url: u64,
        buffer: u64,
        size: u32,
        proposed: u64,
        flags: u32,
        output: u64,
        _reserved: u32,
    ) -> Result<u64, ExitReason> {
        let size = size as usize;
        let proposed = if proposed == 0 {
            None
        } else {
            Some(
                read_text(context.memory, proposed, true)
                    .map_err(|_| ExitReason::IllegalInstruction(0))?,
            )
        };
        if output == 0 {
            return context.state.fail(context.teb, 87, E_POINTER);
        }
        if size > MAX_BUFFER || (buffer == 0 && size != 0) {
            return context.state.fail(context.teb, 87, E_INVALIDARG);
        }
        let mut bytes = vec![0u8; size];
        if size != 0 && context.memory.read_bytes(buffer, &mut bytes).is_err() {
            return context.state.fail(context.teb, 87, E_INVALIDARG);
        }
        let mime = match sniff_mime(&bytes, proposed.as_deref(), flags) {
            Ok(mime) => mime,
            Err(_) => return context.state.fail(context.teb, 87, E_INVALIDARG),
        };
        let pointer = task_string(context.state, context.memory, &mime, true);
        if pointer == 0 {
            return context.state.fail(context.teb, 8, E_OUTOFMEMORY);
        }
        context.memory.write_u64(output, pointer).map_err(fault)?;
        Ok(S_OK)
    }

    pub(crate) fn is_valid_url(
        context: &mut ServiceContext<'_>,
        _bind_ctx: u64,
        url: u64,
        _reserved: u32,
    ) -> Result<u64, ExitReason> {
        if url == 0 {
            return Ok(S_FALSE);
        }
        let Ok(text) = read_text(context.memory, url, true) else {
            return Ok(S_FALSE);
        };
        Ok(u64::from(xenora_win_inet_shell::url::parse(&text).is_ok()))
    }

    pub(crate) fn obtain_user_agent_string(
        context: &mut ServiceContext<'_>,
        _option: u32,
        user_agent: u64,
        size: u64,
    ) -> Result<u64, ExitReason> {
        if user_agent == 0 || size == 0 {
            return context.state.fail(context.teb, 87, E_POINTER);
        }
        let capacity = context.memory.read_u32(size).map_err(fault)?;
        let needed = USER_AGENT.len() + 1;
        if (capacity as usize) < needed {
            context
                .memory
                .write_u32(size, needed as u32)
                .map_err(fault)?;
            return context.state.fail(context.teb, 122, hresult(122));
        }
        let mut bytes = USER_AGENT.as_bytes().to_vec();
        bytes.push(0);
        context
            .memory
            .write_bytes(user_agent, &bytes)
            .map_err(fault)?;
        context
            .memory
            .write_u32(size, needed as u32)
            .map_err(fault)?;
        Ok(S_OK)
    }

    pub(crate) fn co_internet_parse_url(
        context: &mut ServiceContext<'_>,
        url: u64,
        action: u32,
        _flags: u32,
        result: u64,
        capacity: u32,
        length: u64,
        _reserved: u32,
    ) -> Result<u64, ExitReason> {
        let url = match parse_guest_url(context.memory, url, true) {
            Ok(url) => url,
            Err(code) => return context.state.fail(context.teb, 87, code),
        };
        let Some(text) = parse_part(&url, action) else {
            return context.state.fail(context.teb, 87, E_INVALIDARG);
        };
        Ok(copy_string(
            context.memory,
            &text,
            result,
            capacity,
            length,
            true,
        ))
    }

    pub(crate) fn co_internet_parse_url_a(
        context: &mut ServiceContext<'_>,
        url: u64,
        action: u32,
        _flags: u32,
        result: u64,
        capacity: u32,
        length: u64,
        _reserved: u32,
    ) -> Result<u64, ExitReason> {
        let url = match parse_guest_url(context.memory, url, false) {
            Ok(url) => url,
            Err(code) => return context.state.fail(context.teb, 87, code),
        };
        let Some(text) = parse_part(&url, action) else {
            return context.state.fail(context.teb, 87, E_INVALIDARG);
        };
        Ok(copy_string(
            context.memory,
            &text,
            result,
            capacity,
            length,
            false,
        ))
    }

    pub(crate) fn co_internet_combine_url(
        context: &mut ServiceContext<'_>,
        base: u64,
        relative: u64,
        _flags: u32,
        result: u64,
        capacity: u32,
        length: u64,
        _reserved: u32,
    ) -> Result<u64, ExitReason> {
        let base = match parse_guest_url(context.memory, base, true) {
            Ok(url) => url,
            Err(code) => return context.state.fail(context.teb, 87, code),
        };
        let relative = match read_text(context.memory, relative, true) {
            Ok(text) => text,
            Err(_) => return context.state.fail(context.teb, 87, E_INVALIDARG),
        };
        let combined = match combine_url(&base, &relative).and_then(|url| url.to_canonical_string())
        {
            Ok(text) => text,
            Err(_) => return context.state.fail(context.teb, 87, hresult(12005)),
        };
        Ok(copy_string(
            context.memory,
            &combined,
            result,
            capacity,
            length,
            true,
        ))
    }

    pub(crate) fn co_internet_compare_url(
        context: &mut ServiceContext<'_>,
        first: u64,
        second: u64,
        _flags: u32,
    ) -> Result<u64, ExitReason> {
        let first = match parse_guest_url(context.memory, first, true) {
            Ok(url) => url,
            Err(_) => return context.state.fail(context.teb, 87, E_INVALIDARG),
        };
        let second = match parse_guest_url(context.memory, second, true) {
            Ok(url) => url,
            Err(_) => return context.state.fail(context.teb, 87, E_INVALIDARG),
        };
        let left = first.to_canonical_string().unwrap_or_default();
        let right = second
            .to_canonical_string()
            .unwrap_or_default()
            .to_ascii_lowercase();
        Ok(if left.to_ascii_lowercase() == right {
            S_OK
        } else {
            S_FALSE
        })
    }

    pub(crate) fn url_download_to_file_w(
        context: &mut ServiceContext<'_>,
        _caller: u64,
        url: u64,
        file_name: u64,
        _reserved: u32,
        _callback: u64,
    ) -> Result<u64, ExitReason> {
        match download_to(context.state, context.memory, url, file_name, true) {
            Ok(()) => Ok(S_OK),
            Err(code) => context.state.fail(context.teb, 87, code),
        }
    }

    pub(crate) fn url_download_to_file_a(
        context: &mut ServiceContext<'_>,
        _caller: u64,
        url: u64,
        file_name: u64,
        _reserved: u32,
        _callback: u64,
    ) -> Result<u64, ExitReason> {
        match download_to(context.state, context.memory, url, file_name, false) {
            Ok(()) => Ok(S_OK),
            Err(code) => context.state.fail(context.teb, 87, code),
        }
    }

    pub(crate) fn url_download_to_cache_file_w(
        context: &mut ServiceContext<'_>,
        _caller: u64,
        source: u64,
        file_name: u64,
        capacity: u32,
        _reserved: u32,
        _callback: u64,
    ) -> Result<u64, ExitReason> {
        let url = match parse_guest_url(context.memory, source, true) {
            Ok(url) => url,
            Err(code) => return context.state.fail(context.teb, 87, code),
        };
        let path = cache_path(&url);
        let capacity = capacity as usize;
        let needed = path.encode_utf16().count() + 1;
        if file_name == 0 || capacity < needed {
            if file_name != 0 && capacity != 0 {
                let _ = context.memory.write_u16(file_name, 0);
            }
            return context.state.fail(context.teb, 122, hresult(122));
        }
        let mut bytes = Vec::with_capacity(needed * 2);
        for unit in path.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&[0, 0]);
        if context.memory.write_bytes(file_name, &bytes).is_err() {
            return context.state.fail(context.teb, 87, E_INVALIDARG);
        }
        match download_to(context.state, context.memory, source, file_name, true) {
            Ok(()) => Ok(S_OK),
            Err(code) => context.state.fail(context.teb, 87, code),
        }
    }

    // Monikers, streams, bind status callbacks and the security managers are
    // not modelled; every entry point answers E_NOTIMPL.

    pub(crate) fn create_url_moniker(
        _context: &mut ServiceContext<'_>,
        _bind_ctx: u64,
        _url: u64,
        _moniker_out: u64,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn create_url_moniker_ex(
        _context: &mut ServiceContext<'_>,
        _bind_ctx: u64,
        _url: u64,
        _moniker_out: u64,
        _flags: u32,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn url_open_blocking_stream(
        _context: &mut ServiceContext<'_>,
        _caller: u64,
        _url: u64,
        _stream_out: u64,
        _reserved: u32,
        _callback: u64,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn url_open_stream(
        _context: &mut ServiceContext<'_>,
        _caller: u64,
        _url: u64,
        _reserved: u32,
        _callback: u64,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn url_open_pull_stream(
        _context: &mut ServiceContext<'_>,
        _caller: u64,
        _url: u64,
        _reserved: u32,
        _callback: u64,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn register_bind_status_callback(
        _context: &mut ServiceContext<'_>,
        _bind_ctx: u64,
        _callback: u64,
        _previous: u64,
        _reserved: u32,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn revoke_bind_status_callback(
        _context: &mut ServiceContext<'_>,
        _bind_ctx: u64,
        _callback: u64,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn create_async_bind_ctx(
        _context: &mut ServiceContext<'_>,
        _reserved: u32,
        _callback: u64,
        _enum_holder: u64,
        _bind_ctx_out: u64,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn co_internet_create_security_manager(
        _context: &mut ServiceContext<'_>,
        _service_provider: u64,
        _manager_out: u64,
        _reserved: u32,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn co_internet_create_zone_manager(
        _context: &mut ServiceContext<'_>,
        _service_provider: u64,
        _manager_out: u64,
        _reserved: u32,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn co_internet_combine_iu_ri(
        _context: &mut ServiceContext<'_>,
        _base: u64,
        _relative: u64,
        _flags: u32,
        _combined_out: u64,
        _reserved: u64,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn co_internet_is_feature_enabled(
        _context: &mut ServiceContext<'_>,
        _feature: u32,
        _flags: u32,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }

    pub(crate) fn co_internet_set_feature_enabled(
        _context: &mut ServiceContext<'_>,
        _feature: u32,
        _flags: u32,
        _enable: bool,
    ) -> Result<u64, ExitReason> {
        Ok(E_NOTIMPL)
    }
}
