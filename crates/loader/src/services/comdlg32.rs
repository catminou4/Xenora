// SPDX-License-Identifier: GPL-3.0-or-later

//! Bounded `comdlg32.dll` common dialogs.
//!
//! Xenora has no host window. A common dialog therefore selects from a
//! deterministic synthetic choice list instead of blocking on a modal loop.
//! The list comes from the `C:\Windows\xenora-dialog.ini` synthetic file, or
//! from `ServicesState::set_dialog_config` for a host test:
//!
//! ```text
//! open=C:\dir\one.txt
//! open=C:\dir\two.txt
//! save=C:\dir\out.txt
//! color=0x00FF0000
//! font=Consolas
//! ```
//!
//! When the configuration names nothing, the caller's initial file name is
//! accepted if it names an existing synthetic file. The dialog struct
//! layouts, filter parsing, multi-select encoding and `nFileOffset` /
//! `nFileExtension` values come from `xenora-win-inet-shell` and are checked
//! byte for byte there.

use super::ServicesState;
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, MemoryError};
use xenora_win_inet_shell::dialog::{
    OPENFILENAME_SIZE_X64, OpenFileNameRecord, encode_selection, error as cd, file_title,
    parse_filter,
};

const CONFIG_PATH: &str = "C:\\Windows\\xenora-dialog.ini";
const CHOOSECOLOR_SIZE: usize = 72;
const CHOOSEFONT_SIZE: usize = 88;
const CC_RGBINIT: u32 = 0x0000_0001;
const MAX_SELECTION_UNITS: usize = 32_768;

#[derive(Default)]
pub(crate) struct ComDlg32 {
    last_error: u32,
    host_config: Option<String>,
}

impl ComDlg32 {
    /// Install the host-test choice list. The guest path is the synthetic
    /// configuration file instead.
    pub(super) fn set_host_config(&mut self, text: String) {
        self.host_config = Some(text);
    }
}

fn dialog(state: &ServicesState) -> std::sync::MutexGuard<'_, ComDlg32> {
    state.comdlg32.lock().expect("comdlg state")
}

fn fault(error: MemoryError) -> ExitReason {
    ExitReason::MemoryFault(error)
}

fn read_wide(memory: &GuestMemory, address: u64, limit: usize) -> Result<Vec<u16>, u32> {
    if address == 0 {
        return Ok(Vec::new());
    }
    let mut units = Vec::new();
    for index in 0..limit {
        let unit = memory
            .read_u16(address + 2 * index as u64)
            .map_err(|_| cd::CDERR_INITIALIZATION)?;
        if unit == 0 {
            return Ok(units);
        }
        units.push(unit);
    }
    Err(cd::CDERR_INITIALIZATION)
}

fn read_narrow(memory: &GuestMemory, address: u64, limit: usize) -> Result<Vec<u8>, u32> {
    if address == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = Vec::new();
    for index in 0..limit {
        let byte = memory
            .read_u8(address + index as u64)
            .map_err(|_| cd::CDERR_INITIALIZATION)?;
        if byte == 0 {
            return Ok(bytes);
        }
        bytes.push(byte);
    }
    Err(cd::CDERR_INITIALIZATION)
}

fn write_wide(memory: &mut GuestMemory, address: u64, text: &str) -> Result<(), u32> {
    let mut bytes = Vec::new();
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&[0, 0]);
    memory
        .write_bytes(address, &bytes)
        .map_err(|_| cd::FNERR_BUFFERTOOSMALL)
}

/// Write the already-terminated `OPENFILENAME` result without adding a
/// second null, so a multi-select list keeps its exact double null.
fn write_selection(
    memory: &mut GuestMemory,
    address: u64,
    units: &[u16],
    wide: bool,
) -> Result<(), u32> {
    if wide {
        let mut bytes = Vec::with_capacity(units.len() * 2);
        for unit in units {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        memory
            .write_bytes(address, &bytes)
            .map_err(|_| cd::FNERR_BUFFERTOOSMALL)
    } else {
        let bytes: Vec<u8> = units
            .iter()
            .map(|unit| u8::try_from(*unit).unwrap_or(b'?'))
            .collect();
        memory
            .write_bytes(address, &bytes)
            .map_err(|_| cd::FNERR_BUFFERTOOSMALL)
    }
}

fn write_narrow(memory: &mut GuestMemory, address: u64, text: &str) -> Result<(), u32> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    memory
        .write_bytes(address, &bytes)
        .map_err(|_| cd::FNERR_BUFFERTOOSMALL)
}

struct Config {
    open: Vec<String>,
    save: Vec<String>,
    color: u32,
    font: String,
}

fn read_config(state: &ServicesState) -> Config {
    let text = {
        let host = dialog(state).host_config.clone();
        match host {
            Some(text) => Some(text),
            None => state
                .file_contents(CONFIG_PATH)
                .and_then(|bytes| String::from_utf8(bytes).ok()),
        }
    }
    .unwrap_or_default();
    let mut config = Config {
        open: Vec::new(),
        save: Vec::new(),
        color: 0,
        font: "Consolas".into(),
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim().to_ascii_lowercase().as_str() {
            "open" if !value.is_empty() => config.open.push(value.into()),
            "save" if !value.is_empty() => config.save.push(value.into()),
            "color" => {
                config.color = value
                    .trim_start_matches("0x")
                    .parse::<u32>()
                    .ok()
                    .or_else(|| u32::from_str_radix(value.trim_start_matches('#'), 16).ok())
                    .unwrap_or(0);
            }
            "font" if !value.is_empty() => config.font = value.into(),
            _ => {}
        }
    }
    config
}

/// A synthetic file exists when the object table can answer its bytes. A
/// zero-length file is represented by an empty vector and still counts.
fn exists(state: &ServicesState, path: &str) -> bool {
    state.file_contents(path).is_some()
}

fn initial_names(memory: &GuestMemory, record: &OpenFileNameRecord) -> Result<Vec<String>, u32> {
    if record.file == 0 || record.max_file == 0 {
        return Err(cd::FNERR_BUFFERTOOSMALL);
    }
    let units = read_wide(
        memory,
        record.file,
        (record.max_file as usize).min(MAX_SELECTION_UNITS),
    )?;
    let mut names: Vec<String> = Vec::new();
    let mut start = 0;
    while start < units.len() {
        let end = units[start..]
            .iter()
            .position(|unit| *unit == 0)
            .map(|at| start + at)
            .unwrap_or(units.len());
        if end == start {
            break;
        }
        names.push(String::from_utf16_lossy(&units[start..end]));
        start = end + 1;
    }
    if names.len() > 1 {
        let directory = names[0].trim_end_matches(['\\', '/']).to_string();
        let rest = names[1..]
            .iter()
            .map(|name| format!("{directory}\\{name}"))
            .collect();
        return Ok(rest);
    }
    Ok(names)
}

fn select(
    state: &ServicesState,
    open: bool,
    record: &OpenFileNameRecord,
    memory: &GuestMemory,
) -> Result<Vec<String>, u32> {
    let config = read_config(state);
    let configured = if open { &config.open } else { &config.save };
    let initial = initial_names(memory, record)?;
    let mut choices = if !configured.is_empty() {
        configured.clone()
    } else if !initial.is_empty() {
        initial
    } else {
        return Err(cd::FNERR_INVALIDFILENAME);
    };
    if choices.len() > 1 && !record.multi_select() {
        choices.truncate(1);
    }
    if record.flags & xenora_win_inet_shell::dialog::ofn::FILEMUSTEXIST != 0
        && choices.iter().any(|path| !exists(state, path))
    {
        return Err(cd::FNERR_INVALIDFILENAME);
    }
    Ok(choices)
}

fn file_dialog(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    open: bool,
    wide: bool,
) -> Result<u64, ExitReason> {
    if address == 0 {
        dialog(state).last_error = cd::CDERR_STRUCTSIZE;
        return state.fail(teb, 87, 0);
    }
    let mut bytes = [0u8; OPENFILENAME_SIZE_X64];
    if memory.read_bytes(address, &mut bytes).is_err() {
        return Err(fault(MemoryError::UnmappedAddress(address)));
    }
    let record = match OpenFileNameRecord::from_bytes(&bytes) {
        Ok(record) => record,
        Err(error) => {
            dialog(state).last_error = error;
            return state.fail(teb, 87, 0);
        }
    };
    if let Err(error) = record.validate() {
        dialog(state).last_error = error;
        return state.fail(teb, 87, 0);
    }
    if record.filter != 0 {
        let units = match read_wide(memory, record.filter, MAX_SELECTION_UNITS) {
            Ok(units) => units,
            Err(error) => {
                dialog(state).last_error = error;
                return state.fail(teb, 87, 0);
            }
        };
        if parse_filter(&units).is_err() {
            dialog(state).last_error = cd::CDERR_LOADSTRFAILURE;
            return state.fail(teb, 87, 0);
        }
    }
    let choices = match select(state, open, &record, memory) {
        Ok(choices) => choices,
        Err(error) => {
            dialog(state).last_error = error;
            return state.fail(teb, 87, 0);
        }
    };
    let selection = match encode_selection(&choices) {
        Ok(selection) => selection,
        Err(error) => {
            dialog(state).last_error = error;
            return state.fail(teb, 87, 0);
        }
    };
    let capacity = record.max_file as usize;
    if selection.text.len() > capacity {
        dialog(state).last_error = cd::FNERR_BUFFERTOOSMALL;
        return state.fail(teb, 122, 0);
    }
    if write_selection(memory, record.file, &selection.text, wide).is_err() {
        dialog(state).last_error = cd::FNERR_BUFFERTOOSMALL;
        return state.fail(teb, 122, 0);
    }
    memory
        .write_u16(address + 100, selection.file_offset)
        .map_err(fault)?;
    memory
        .write_u16(address + 102, selection.file_extension)
        .map_err(fault)?;
    dialog(state).last_error = 0;
    Ok(1)
}

fn get_file_title(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    path: u64,
    output: u64,
    capacity: u16,
    wide: bool,
) -> Result<u64, ExitReason> {
    if path == 0 {
        return state.fail(teb, 87, 0);
    }
    let path = if wide {
        match read_wide(memory, path, MAX_SELECTION_UNITS) {
            Ok(units) => String::from_utf16_lossy(&units),
            Err(_) => return state.fail(teb, 87, 0),
        }
    } else {
        match read_narrow(memory, path, MAX_SELECTION_UNITS) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(_) => return state.fail(teb, 87, 0),
        }
    };
    let (title, needed) = file_title(&path);
    if output == 0 || capacity == 0 {
        return Ok(needed as u64);
    }
    if (capacity as usize) < needed {
        return Ok(needed as u64);
    }
    let written = if wide {
        write_wide(memory, output, &title)
    } else {
        write_narrow(memory, output, &title)
    };
    if written.is_err() {
        return state.fail(teb, 122, 0);
    }
    Ok((needed - 1) as u64)
}

fn choose_color(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
) -> Result<u64, ExitReason> {
    let mut record = [0u8; CHOOSECOLOR_SIZE];
    if address == 0 || memory.read_bytes(address, &mut record).is_err() {
        dialog(state).last_error = cd::CDERR_STRUCTSIZE;
        return state.fail(teb, 87, 0);
    }
    let size = u32::from_le_bytes(record[0..4].try_into().expect("four bytes"));
    if size as usize != CHOOSECOLOR_SIZE {
        dialog(state).last_error = cd::CDERR_STRUCTSIZE;
        return state.fail(teb, 87, 0);
    }
    let current = u32::from_le_bytes(record[24..28].try_into().expect("four bytes"));
    let flags = u32::from_le_bytes(record[40..44].try_into().expect("four bytes"));
    let config = read_config(state);
    let selected = if flags & CC_RGBINIT != 0 && current != 0 {
        current
    } else if config.color != 0 {
        config.color
    } else {
        current
    };
    memory.write_u32(address + 24, selected).map_err(fault)?;
    dialog(state).last_error = 0;
    Ok(1)
}

fn choose_font(
    state: &ServicesState,
    memory: &mut GuestMemory,
    teb: u64,
    address: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let mut record = [0u8; CHOOSEFONT_SIZE];
    if address == 0 || memory.read_bytes(address, &mut record).is_err() {
        dialog(state).last_error = cd::CDERR_STRUCTSIZE;
        return state.fail(teb, 87, 0);
    }
    let size = u32::from_le_bytes(record[0..4].try_into().expect("four bytes"));
    if size as usize != CHOOSEFONT_SIZE {
        dialog(state).last_error = cd::CDERR_STRUCTSIZE;
        return state.fail(teb, 87, 0);
    }
    let logfont = u64::from_le_bytes(record[24..32].try_into().expect("eight bytes"));
    if logfont != 0 {
        let config = read_config(state);
        // LOGFONTW: lfHeight at 0, lfFaceName at 28 (32 UTF-16 units).
        if wide {
            memory.write_u32(logfont, (-16i32) as u32).map_err(fault)?;
            let mut face = [0u8; 64];
            for (index, unit) in config.font.encode_utf16().take(31).enumerate() {
                face[index * 2..index * 2 + 2].copy_from_slice(&unit.to_le_bytes());
            }
            memory.write_bytes(logfont + 28, &face).map_err(fault)?;
        }
    }
    dialog(state).last_error = 0;
    Ok(1)
}

fn unsupported_dialog(state: &ServicesState, teb: u64) -> Result<u64, ExitReason> {
    dialog(state).last_error = cd::CDERR_DIALOGFAILURE;
    state.fail(teb, 87, 0)
}

/// Implementations behind the generated adapters. The dialog state and the
/// synthetic choice list stay with the module; the adapters only read the
/// documented Win64 arguments.
pub(crate) mod handlers {
    use super::*;
    use crate::runtime::ServiceContext;

    /// `GetOpenFileNameW` answers TRUE when the synthetic list names a file.
    pub(crate) fn get_open_file_name_w(
        context: &mut ServiceContext<'_>,
        address: u64,
    ) -> Result<bool, ExitReason> {
        file_dialog(
            context.state,
            context.memory,
            context.teb,
            address,
            true,
            true,
        )
        .map(|value| value != 0)
    }

    pub(crate) fn get_open_file_name_a(
        context: &mut ServiceContext<'_>,
        address: u64,
    ) -> Result<bool, ExitReason> {
        file_dialog(
            context.state,
            context.memory,
            context.teb,
            address,
            true,
            false,
        )
        .map(|value| value != 0)
    }

    pub(crate) fn get_save_file_name_w(
        context: &mut ServiceContext<'_>,
        address: u64,
    ) -> Result<bool, ExitReason> {
        file_dialog(
            context.state,
            context.memory,
            context.teb,
            address,
            false,
            true,
        )
        .map(|value| value != 0)
    }

    pub(crate) fn get_save_file_name_a(
        context: &mut ServiceContext<'_>,
        address: u64,
    ) -> Result<bool, ExitReason> {
        file_dialog(
            context.state,
            context.memory,
            context.teb,
            address,
            false,
            false,
        )
        .map(|value| value != 0)
    }

    pub(crate) fn get_file_title_w(
        context: &mut ServiceContext<'_>,
        path: u64,
        output: u64,
        capacity: u32,
    ) -> Result<i32, ExitReason> {
        get_file_title(
            context.state,
            context.memory,
            context.teb,
            path,
            output,
            capacity as u16,
            true,
        )
        .map(|value| value as i32)
    }

    pub(crate) fn get_file_title_a(
        context: &mut ServiceContext<'_>,
        path: u64,
        output: u64,
        capacity: u32,
    ) -> Result<i32, ExitReason> {
        get_file_title(
            context.state,
            context.memory,
            context.teb,
            path,
            output,
            capacity as u16,
            false,
        )
        .map(|value| value as i32)
    }

    pub(crate) fn comm_dlg_extended_error(
        context: &mut ServiceContext<'_>,
    ) -> Result<u32, ExitReason> {
        Ok(dialog(context.state).last_error)
    }

    pub(crate) fn choose_color_w(
        context: &mut ServiceContext<'_>,
        address: u64,
    ) -> Result<bool, ExitReason> {
        choose_color(context.state, context.memory, context.teb, address).map(|value| value != 0)
    }

    pub(crate) fn choose_color_a(
        context: &mut ServiceContext<'_>,
        address: u64,
    ) -> Result<bool, ExitReason> {
        choose_color(context.state, context.memory, context.teb, address).map(|value| value != 0)
    }

    pub(crate) fn choose_font_w(
        context: &mut ServiceContext<'_>,
        address: u64,
    ) -> Result<bool, ExitReason> {
        choose_font(context.state, context.memory, context.teb, address, true)
            .map(|value| value != 0)
    }

    pub(crate) fn choose_font_a(
        context: &mut ServiceContext<'_>,
        address: u64,
    ) -> Result<bool, ExitReason> {
        choose_font(context.state, context.memory, context.teb, address, false)
            .map(|value| value != 0)
    }

    /// `FindText`, `ReplaceText`, `PrintDlg` and `PageSetupDlg` take one
    /// structure pointer and report `CDERR_DIALOGFAILURE`.
    pub(crate) fn unsupported_dialog(
        context: &mut ServiceContext<'_>,
        _address: u64,
    ) -> Result<bool, ExitReason> {
        super::unsupported_dialog(context.state, context.teb).map(|value| value != 0)
    }

    /// `PrintDlgEx` returns an HRESULT: `E_NOTIMPL` for a printer dialog that
    /// cannot be shown, with `CDERR_DIALOGFAILURE` recorded for the extended
    /// error query.
    pub(crate) fn print_dlg_ex(
        context: &mut ServiceContext<'_>,
        _address: u64,
    ) -> Result<u32, ExitReason> {
        dialog(context.state).last_error = cd::CDERR_DIALOGFAILURE;
        Ok(0x8000_4001)
    }
}
