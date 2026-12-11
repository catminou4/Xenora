// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest path and name helpers shared by Toolhelp32 and PSAPI.
//!
//! Toolhelp32 captures names and paths into fixed-size structures; PSAPI
//! queries return those names to buffers with their own truncation contracts.
//! Both use one drive-path conversion and one encoded write so the same image
//! always has the same name and device path.

use crate::memory::GuestMemory;

/// `ERROR_FILE_INVALID`: the address is not inside any mapped section.
const ERROR_FILE_INVALID: u32 = 1006;
/// `ERROR_INSUFFICIENT_BUFFER`: the name buffer cannot hold a terminator.
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

/// The file name of an executable path without its directory components.
pub(super) fn file_name_of(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// The NT device path of a synthetic drive path, as
/// `GetMappedFileName` and `GetProcessImageFileName` document their output:
/// `C:\dir\file` becomes `\Device\HarddiskVolume1\dir\file`. A path that
/// already names a device is returned unchanged.
pub(super) fn nt_device_path(path: &str) -> String {
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let rest = &path[2..];
        let rest = rest.strip_prefix('\\').unwrap_or(rest);
        if rest.is_empty() {
            "\\Device\\HarddiskVolume1".to_owned()
        } else {
            format!("\\Device\\HarddiskVolume1\\{rest}")
        }
    } else {
        path.to_owned()
    }
}

/// Read a name into a caller buffer, NUL terminated, truncating when the
/// buffer cannot hold the whole name. Returns the characters written without
/// the terminator, or `None` when the buffer cannot hold a terminator at all
/// or the destination is not writable. Wide names count UTF-16 units; narrow
/// names count bytes and replace a non-ASCII byte with `?`.
pub(super) fn write_c_string(
    memory: &mut GuestMemory,
    buffer: u64,
    capacity: u32,
    name: &str,
    wide: bool,
) -> Option<u32> {
    if buffer == 0 || capacity == 0 {
        return None;
    }
    let limit = (capacity - 1) as usize;
    if wide {
        let units: Vec<u16> = name.encode_utf16().take(limit).collect();
        let bytes: Vec<u8> = units
            .iter()
            .flat_map(|unit| unit.to_le_bytes())
            .chain([0, 0])
            .collect();
        memory.write_bytes(buffer, &bytes).ok()?;
        Some(units.len() as u32)
    } else {
        let mut bytes: Vec<u8> = name
            .bytes()
            .take(limit)
            .map(|byte| if byte.is_ascii() { byte } else { b'?' })
            .collect();
        bytes.push(0);
        memory.write_bytes(buffer, &bytes).ok()?;
        Some((bytes.len() - 1) as u32)
    }
}

/// `ERROR_FILE_INVALID`, the answer of `GetMappedFileName` for an address
/// that is not part of a mapped file.
pub(super) fn mapped_file_error() -> u32 {
    ERROR_FILE_INVALID
}

/// `ERROR_INSUFFICIENT_BUFFER`, the answer of a name query whose buffer
/// cannot hold the name and its terminator.
pub(super) fn insufficient_buffer_error() -> u32 {
    ERROR_INSUFFICIENT_BUFFER
}

#[cfg(test)]
mod tests {
    use super::{file_name_of, nt_device_path};

    #[test]
    fn drive_paths_convert_to_the_documented_device_form() {
        assert_eq!(
            nt_device_path("C:\\games\\title.exe"),
            "\\Device\\HarddiskVolume1\\games\\title.exe"
        );
        assert_eq!(
            nt_device_path("c:\\title.dll"),
            "\\Device\\HarddiskVolume1\\title.dll"
        );
        assert_eq!(
            nt_device_path("\\Device\\HarddiskVolume1\\x.dll"),
            "\\Device\\HarddiskVolume1\\x.dll"
        );
    }

    #[test]
    fn the_file_name_strips_directories() {
        assert_eq!(file_name_of("C:\\a\\b.dll"), "b.dll");
        assert_eq!(file_name_of("b.dll"), "b.dll");
    }
}
