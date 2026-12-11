// SPDX-License-Identifier: GPL-3.0-or-later

//! The `shell32.dll` folder and command-line services.
//!
//! Known folders are answered from a fixed public table and created in the
//! synthetic `C:` drive, never on the host filesystem. `CommandLineToArgvW`
//! implements the documented `2n`/`2n+1` backslash rules and returns one
//! `LocalAlloc` block that the guest frees with `LocalFree`.

use crate::cpu::ExitReason;
use crate::memory::PROCESS_HEAP;
use crate::runtime::ServiceContext;

use super::super::com;
use super::super::files::{self, EnsureDirectory, GuestPathProbe};
use super::text::{self, Text, Unit};
use super::{E_INVALIDARG, E_POINTER, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, MAX_PATH};

/// `E_OUTOFMEMORY`.
const E_OUTOFMEMORY: u32 = 0x8007_000E;
/// `E_FAIL`.
const E_FAIL: u32 = 0x8000_4005;
/// `ERROR_BAD_PATHNAME`.
const ERROR_BAD_PATHNAME: u32 = 161;
/// `ERROR_SUCCESS`.
const ERROR_SUCCESS: u32 = 0;

/// `KF_FLAG_INIT`.
const KF_FLAG_INIT: u32 = 0x0000_0400;
/// `KF_FLAG_CREATE`.
const KF_FLAG_CREATE: u32 = 0x0000_8000;
/// `CSIDL_FLAG_CREATE`.
const CSIDL_FLAG_CREATE: u32 = 0x0000_8000;

/// One public known folder: its `KNOWNFOLDERID` in on-disk GUID layout and the
/// directory Xenora gives the guest process.
struct KnownFolder {
    guid: [u8; 16],
    path: &'static str,
}

const KNOWN_FOLDERS: [KnownFolder; 9] = [
    // FOLDERID_Profile
    KnownFolder {
        guid: [
            0x8F, 0x85, 0x6C, 0x5E, 0x22, 0x0E, 0x60, 0x47, 0x9A, 0xFE, 0xEA, 0x33, 0x17, 0xB6,
            0x71, 0x73,
        ],
        path: "C:\\Users\\Player",
    },
    // FOLDERID_LocalAppData
    KnownFolder {
        guid: [
            0x85, 0x27, 0xB3, 0xF1, 0xBA, 0x6F, 0xCF, 0x4F, 0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15,
            0x70, 0x91,
        ],
        path: "C:\\Users\\Player\\AppData\\Local",
    },
    // FOLDERID_RoamingAppData
    KnownFolder {
        guid: [
            0xDB, 0x85, 0xB6, 0x3E, 0xF9, 0x65, 0xF6, 0x4C, 0xA0, 0x3A, 0xE3, 0xEF, 0x65, 0x72,
            0x9F, 0x3D,
        ],
        path: "C:\\Users\\Player\\AppData\\Roaming",
    },
    // FOLDERID_Documents
    KnownFolder {
        guid: [
            0xD0, 0x9A, 0xD3, 0xFD, 0x8F, 0x23, 0xAF, 0x46, 0xAD, 0xB4, 0x6C, 0x85, 0x48, 0x03,
            0x69, 0xC7,
        ],
        path: "C:\\Users\\Player\\Documents",
    },
    // FOLDERID_SavedGames
    KnownFolder {
        guid: [
            0xFF, 0x32, 0x5C, 0x4C, 0x9D, 0xBB, 0xB0, 0x43, 0xB5, 0xB4, 0x2D, 0x72, 0xE5, 0x4E,
            0xAA, 0xA4,
        ],
        path: "C:\\Users\\Player\\Saved Games",
    },
    // FOLDERID_Desktop
    KnownFolder {
        guid: [
            0x3A, 0xCC, 0xBF, 0xB4, 0x2C, 0xDB, 0x4C, 0x42, 0xB0, 0x29, 0x7F, 0xE9, 0x9A, 0x87,
            0xC6, 0x41,
        ],
        path: "C:\\Users\\Player\\Desktop",
    },
    // FOLDERID_ProgramData
    KnownFolder {
        guid: [
            0x82, 0x5D, 0xAB, 0x62, 0xC1, 0xFD, 0xC3, 0x4D, 0xA9, 0xDD, 0x07, 0x0D, 0x1D, 0x49,
            0x5D, 0x97,
        ],
        path: "C:\\ProgramData",
    },
    // FOLDERID_Windows
    KnownFolder {
        guid: [
            0x04, 0xF4, 0x8B, 0xF3, 0x43, 0x1D, 0xF2, 0x42, 0x93, 0x05, 0x67, 0xDE, 0x0B, 0x28,
            0xFC, 0x23,
        ],
        path: "C:\\Windows",
    },
    // FOLDERID_System
    KnownFolder {
        guid: [
            0x77, 0x4E, 0xC1, 0x1A, 0xE7, 0x02, 0x5D, 0x4E, 0xB7, 0x44, 0x2E, 0xB1, 0xAE, 0x51,
            0x98, 0xB7,
        ],
        path: "C:\\Windows\\System32",
    },
];

/// Creates the folder in the synthetic drive table when the caller asked for
/// it, and answers whether the directory existed before the call.
fn ensure_known_folder(context: &ServiceContext<'_>, path: &str) -> EnsureDirectory {
    files::ensure_guest_directory_text(context.state, path)
}

/// `SHGetKnownFolderPath`: one public known folder's path, allocated with
/// `CoTaskMemAlloc` so the guest frees it with `CoTaskMemFree`.
pub(crate) fn sh_get_known_folder_path(
    context: &mut ServiceContext<'_>,
    folder_id: u64,
    flags: u32,
    token: u64,
    path_out: u64,
) -> Result<i32, ExitReason> {
    if path_out == 0 {
        return Ok(E_POINTER as i32);
    }
    if folder_id == 0 {
        return Ok(E_INVALIDARG as i32);
    }
    // Token 0 is the callers own token; -1 is the current user.
    if token != 0 && token != u64::MAX {
        return Ok(E_INVALIDARG as i32);
    }
    let mut guid = [0u8; 16];
    context
        .memory
        .read_bytes(folder_id, &mut guid)
        .map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_bytes(path_out, &0u64.to_le_bytes())
        .map_err(ExitReason::MemoryFault)?;
    let Some(folder) = KNOWN_FOLDERS.iter().find(|folder| folder.guid == guid) else {
        return Ok(E_INVALIDARG as i32);
    };
    if flags & (KF_FLAG_CREATE | KF_FLAG_INIT) != 0 {
        ensure_known_folder(context, folder.path);
    }
    let units: Vec<u16> = folder.path.encode_utf16().collect();
    let address = com::co_task_mem_alloc(context, (units.len() as u64 + 1) * 2)?;
    if address == 0 {
        return Ok(E_OUTOFMEMORY as i32);
    }
    text::write_text::<u16>(context.memory, address, &units).map_err(ExitReason::MemoryFault)?;
    context
        .memory
        .write_bytes(path_out, &address.to_le_bytes())
        .map_err(ExitReason::MemoryFault)?;
    Ok(0)
}

/// The CSIDL values `SHGetFolderPath` maps to a known folder, with the folder
/// they name. `CSIDL_FLAG_CREATE` is handled separately.
const CSIDL_PERSONAL: u32 = 0x0005;
const CSIDL_DESKTOPDIRECTORY: u32 = 0x0010;
const CSIDL_APPDATA: u32 = 0x001A;
const CSIDL_LOCAL_APPDATA: u32 = 0x001C;
const CSIDL_COMMON_APPDATA: u32 = 0x0023;
const CSIDL_WINDOWS: u32 = 0x0024;
const CSIDL_SYSTEM: u32 = 0x0025;
const CSIDL_PROFILE: u32 = 0x0028;

fn csidl_path(csidl: u32) -> Option<&'static str> {
    Some(match csidl {
        CSIDL_PROFILE => "C:\\Users\\Player",
        CSIDL_LOCAL_APPDATA => "C:\\Users\\Player\\AppData\\Local",
        CSIDL_APPDATA => "C:\\Users\\Player\\AppData\\Roaming",
        CSIDL_PERSONAL => "C:\\Users\\Player\\Documents",
        CSIDL_DESKTOPDIRECTORY => "C:\\Users\\Player\\Desktop",
        CSIDL_COMMON_APPDATA => "C:\\ProgramData",
        CSIDL_WINDOWS => "C:\\Windows",
        CSIDL_SYSTEM => "C:\\Windows\\System32",
        _ => return None,
    })
}

/// `SHGetFolderPathA/W`: the `CSIDL` folder written into a `MAX_PATH` buffer.
pub(crate) fn sh_get_folder_path<U: Unit>(
    context: &mut ServiceContext<'_>,
    _window: u64,
    csidl: u32,
    token: u64,
    _flags: u32,
    path: u64,
) -> Result<i32, ExitReason> {
    if path == 0 {
        return Ok(E_INVALIDARG as i32);
    }
    let create = csidl & CSIDL_FLAG_CREATE != 0;
    // Every documented CSIDL value is below `0x100`; the flags above that
    // therefore do not collide with the folder selector.
    let csidl = csidl & 0x0000_00FF;
    let Some(folder) = csidl_path(csidl) else {
        return Ok(E_INVALIDARG as i32);
    };
    // An impersonation token other than the caller's is refused, as with
    // `SHGetKnownFolderPath`.
    if token != 0 && token != u64::MAX {
        return Ok(E_INVALIDARG as i32);
    }
    if create {
        ensure_known_folder(context, folder);
    }
    let units: Vec<U> = text::from_ascii::<U>(folder.as_bytes());
    if units.len() > MAX_PATH - 1 {
        return Ok(E_FAIL as i32);
    }
    text::write_text::<U>(context.memory, path, &units).map_err(ExitReason::MemoryFault)?;
    Ok(0)
}

/// `SHCreateDirectoryExA/W`: creates every missing directory below a guest
/// path and answers the documented Win32 status code.
pub(crate) fn sh_create_directory_ex<U: Unit>(
    context: &mut ServiceContext<'_>,
    _window: u64,
    path: u64,
    _security: u64,
) -> Result<u32, ExitReason> {
    let name = match text::read_text::<U>(context.memory, path, MAX_PATH - 1) {
        Ok(Text::Units(units)) => text::to_string(&units),
        Ok(Text::Null) => return Ok(ERROR_BAD_PATHNAME),
        Ok(Text::TooLong) => return Ok(ERROR_BAD_PATHNAME),
        Err(error) => return Err(ExitReason::MemoryFault(error)),
    };
    match files::probe_guest_text(context.state, &name) {
        GuestPathProbe::Directory => Ok(ERROR_ALREADY_EXISTS),
        GuestPathProbe::File => Ok(ERROR_FILE_EXISTS),
        GuestPathProbe::Missing(_) => {
            match files::ensure_guest_directory_text(context.state, &name) {
                EnsureDirectory::Created => Ok(ERROR_SUCCESS),
                EnsureDirectory::Existed => Ok(ERROR_ALREADY_EXISTS),
                EnsureDirectory::Failed(code) => Ok(code),
            }
        }
    }
}

/// Parses one command line into arguments with the documented
/// `CommandLineToArgvW` rules: backslashes are literal unless they precede a
/// double quote, `2n` backslashes before a quote produce `n` backslashes and
/// toggle quoting, and `2n+1` backslashes produce `n` backslashes and one
/// literal quote.
fn split_arguments(line: &[u16]) -> Vec<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const SEPARATOR: u16 = b' ' as u16;
    const TAB: u16 = b'\t' as u16;
    const BACKSLASH: u16 = b'\\' as u16;

    let mut arguments = Vec::new();
    if line.is_empty() {
        return arguments;
    }
    // argv[0] has its own rule: a leading quote runs to the next quote, and
    // otherwise the program name ends at the first space or tab.
    let mut index = 0;
    if line[0] == QUOTE {
        index = 1;
        let start = index;
        while index < line.len() && line[index] != QUOTE {
            index += 1;
        }
        arguments.push(line[start..index].to_vec());
        if index < line.len() {
            index += 1;
        }
    } else {
        let start = index;
        while index < line.len() && line[index] != SEPARATOR && line[index] != TAB {
            index += 1;
        }
        arguments.push(line[start..index].to_vec());
    }
    loop {
        while index < line.len() && (line[index] == SEPARATOR || line[index] == TAB) {
            index += 1;
        }
        if index >= line.len() {
            break;
        }
        let mut argument = Vec::new();
        let mut backslashes = 0usize;
        let mut quoted = false;
        while index < line.len() {
            let unit = line[index];
            if unit == BACKSLASH {
                backslashes += 1;
                index += 1;
                continue;
            }
            if unit == QUOTE {
                argument.extend(std::iter::repeat_n(BACKSLASH, backslashes / 2));
                if backslashes % 2 == 1 {
                    argument.push(QUOTE);
                } else {
                    quoted = !quoted;
                }
                backslashes = 0;
                index += 1;
                continue;
            }
            argument.extend(std::iter::repeat_n(BACKSLASH, backslashes));
            backslashes = 0;
            if !quoted && (unit == SEPARATOR || unit == TAB) {
                break;
            }
            argument.push(unit);
            index += 1;
        }
        argument.extend(std::iter::repeat_n(BACKSLASH, backslashes));
        arguments.push(argument);
    }
    arguments
}

/// `CommandLineToArgvW`: splits a command line into a single guest `LocalAlloc`
/// block holding the pointer array followed by the wide strings.
pub(crate) fn command_line_to_argv_w(
    context: &mut ServiceContext<'_>,
    command_line: u64,
    argument_count: u64,
) -> Result<u64, ExitReason> {
    if command_line == 0 || argument_count == 0 {
        return context
            .state
            .fail(context.teb, super::ERROR_INVALID_PARAMETER, 0);
    }
    let mut arguments = match text::read_text::<u16>(context.memory, command_line, 32_767) {
        Ok(Text::Units(units)) => split_arguments(&units),
        Ok(Text::Null) => {
            return context
                .state
                .fail(context.teb, super::ERROR_INVALID_PARAMETER, 0);
        }
        Ok(Text::TooLong) => {
            return context
                .state
                .fail(context.teb, super::ERROR_INVALID_NAME, 0);
        }
        Err(error) => return Err(ExitReason::MemoryFault(error)),
    };
    // An empty command line still names the program the process started as.
    if arguments.is_empty() {
        let image = context
            .state
            .crt_arguments()
            .for_command_line()
            .into_iter()
            .next()
            .unwrap_or_default();
        if image.is_empty() {
            return context
                .state
                .fail(context.teb, super::ERROR_INVALID_PARAMETER, 0);
        }
        arguments.push(image.encode_utf16().collect());
    }
    let count = arguments.len();
    let mut size = (count as u64) * 8;
    for argument in &arguments {
        size += (argument.len() as u64 + 1) * 2;
    }
    let block = context
        .memory
        .map_heap_allocation(PROCESS_HEAP, size as usize)
        .map_err(ExitReason::MemoryFault)?;
    if block == 0 {
        return context
            .state
            .fail(context.teb, super::ERROR_NOT_ENOUGH_MEMORY, 0);
    }
    let mut text_address = block + (count as u64) * 8;
    for (index, argument) in arguments.iter().enumerate() {
        text::write_text::<u16>(context.memory, text_address, argument)
            .map_err(ExitReason::MemoryFault)?;
        context
            .memory
            .write_bytes(block + (index as u64) * 8, &text_address.to_le_bytes())
            .map_err(ExitReason::MemoryFault)?;
        text_address += (argument.len() as u64 + 1) * 2;
    }
    context
        .memory
        .write_bytes(argument_count, &(count as u32).to_le_bytes())
        .map_err(ExitReason::MemoryFault)?;
    Ok(block)
}
