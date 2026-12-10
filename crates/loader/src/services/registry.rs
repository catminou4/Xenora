// SPDX-License-Identifier: GPL-3.0-or-later

//! Guest registry: a read-write current-user hive and a synthetic read-only
//! local-machine hive. Every value keeps the type it was stored with. String
//! data is held as UTF-16 exactly as Windows stores it, and narrow calls use
//! the guest's synthetic UTF-8 encoding, the same convention the narrow names
//! of the runtime already follow.

use super::environment;
use super::sysinfo::GuestSystemProfile;
use super::{ERROR_ACCESS_DENIED, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED, ServicesState};
use crate::cpu::ExitReason;
use crate::memory::{GuestMemory, MemoryError};
use std::collections::BTreeMap;

const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_UNSUPPORTED_TYPE: u32 = 1630;

const HKEY_CLASSES_ROOT: u32 = 0x8000_0000;
const HKCU: u32 = 0x8000_0001;
const HKLM: u32 = 0x8000_0002;
const HKEY_USERS: u32 = 0x8000_0003;
const HKEY_CURRENT_CONFIG: u32 = 0x8000_0005;
const ROOTS: [u32; 5] = [
    HKEY_CLASSES_ROOT,
    HKCU,
    HKLM,
    HKEY_USERS,
    HKEY_CURRENT_CONFIG,
];

const KEY_QUERY_VALUE: u32 = 1;
const KEY_SET_VALUE: u32 = 2;
const KEY_CREATE_SUB_KEY: u32 = 4;
const KEY_ENUMERATE_SUB_KEYS: u32 = 8;
const KEY_NOTIFY: u32 = 0x0010;
const DELETE: u32 = 0x0001_0000;
const LEGACY_ACCESS: u32 = KEY_QUERY_VALUE
    | KEY_SET_VALUE
    | KEY_CREATE_SUB_KEY
    | KEY_ENUMERATE_SUB_KEYS
    | KEY_NOTIFY
    | DELETE;
const MACHINE_ACCESS: u32 = KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS | KEY_NOTIFY;
const SUPPORTED_ACCESS: u32 = LEGACY_ACCESS;
const WOW64_VIEWS: u32 = 0x0300;

const REG_NONE: u32 = 0;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;
const REG_QWORD: u32 = 11;

const RRF_RT_REG_NONE: u32 = 0x0000_0001;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const RRF_RT_REG_EXPAND_SZ: u32 = 0x0000_0004;
const RRF_RT_REG_BINARY: u32 = 0x0000_0008;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
const RRF_RT_REG_MULTI_SZ: u32 = 0x0000_0020;
const RRF_RT_REG_QWORD: u32 = 0x0000_0040;
const RRF_RT_ANY: u32 = 0x0000_ffff;
const RRF_NOEXPAND: u32 = 0x1000_0000;
const RRF_TYPE_MASK: u32 = 0x0000_ffff;
const RRF_ZEROONFAILURE: u32 = 0x2000_0000;
const RRF_SUBKEY_WOW6464KEY: u32 = 0x0001_0000;
const RRF_SUBKEY_WOW6432KEY: u32 = 0x0002_0000;
const RRF_KNOWN: u32 =
    RRF_RT_ANY | RRF_NOEXPAND | RRF_ZEROONFAILURE | RRF_SUBKEY_WOW6464KEY | RRF_SUBKEY_WOW6432KEY;

const REG_CREATED_NEW_KEY: u32 = 1;
const REG_OPENED_EXISTING_KEY: u32 = 2;

const MAX_NAME_UNITS: usize = 1024;
const MAX_KEY_DEPTH: usize = 32;
const MAX_KEYS: usize = 128;
const MAX_VALUES: usize = 256;
const MAX_HANDLES: usize = 128;
const MAX_PROCESSORS: u32 = 64;
/// The documented maximum size of a registry value is bounded here so one
/// guest run cannot allocate without limit.
const MAX_VALUE_BYTES: u64 = 65_536;
const HANDLE_BASE: u64 = 0x5245_4700_0000_0000;

type KeyTree = BTreeMap<String, BTreeMap<String, Value>>;

enum RegistryError {
    Status(u32),
    Memory(MemoryError),
}

impl From<u32> for RegistryError {
    fn from(status: u32) -> Self {
        Self::Status(status)
    }
}

impl From<MemoryError> for RegistryError {
    fn from(error: MemoryError) -> Self {
        Self::Memory(error)
    }
}

type RegistryResult<T> = Result<T, RegistryError>;

#[derive(Clone)]
struct Value {
    kind: u32,
    data: Vec<u8>,
}

fn wide_units(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn units_bytes(units: &[u16]) -> Vec<u8> {
    units.iter().flat_map(|unit| unit.to_le_bytes()).collect()
}

fn string_bytes(text: &str) -> Vec<u8> {
    units_bytes(&wide_units(text))
}

fn multi_string_bytes(parts: &[&str]) -> Vec<u8> {
    let mut units: Vec<u16> = Vec::new();
    for part in parts {
        units.extend(part.encode_utf16());
        units.push(0);
    }
    units.push(0);
    units_bytes(&units)
}

fn decode_units(bytes: &[u8]) -> RegistryResult<Vec<u16>> {
    if !bytes.len().is_multiple_of(2) {
        return Err(ERROR_INVALID_PARAMETER.into());
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect())
}

impl Value {
    fn dword(value: u32) -> Self {
        Self {
            kind: REG_DWORD,
            data: value.to_le_bytes().to_vec(),
        }
    }

    fn sz(text: &str) -> Self {
        Self {
            kind: REG_SZ,
            data: string_bytes(text),
        }
    }

    fn multi(parts: &[&str]) -> Self {
        Self {
            kind: REG_MULTI_SZ,
            data: multi_string_bytes(parts),
        }
    }
}

/// Which hive a handle addresses. Only the current-user hive is writable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hive {
    CurrentUser,
    LocalMachine,
    Unsupported,
}

fn hive_of(root: u32) -> Hive {
    match root {
        HKCU => Hive::CurrentUser,
        HKLM => Hive::LocalMachine,
        _ => Hive::Unsupported,
    }
}

fn predefined_root(handle: u64) -> Option<u32> {
    // Win64 sign-extends the LONG from winreg.h. Older Xenora guests also
    // pass the zero-extended form of the same root constant.
    ROOTS
        .into_iter()
        .find(|&root| handle == u64::from(root) || handle == i64::from(root as i32) as u64)
}

fn requested_access(mask: u32) -> RegistryResult<u32> {
    if mask & WOW64_VIEWS == WOW64_VIEWS {
        return Err(ERROR_INVALID_PARAMETER.into());
    }
    Ok(mask & SUPPORTED_ACCESS)
}

fn read_name(memory: &GuestMemory, address: u64, wide: bool) -> RegistryResult<String> {
    if address == 0 {
        return Ok(String::new());
    }
    if wide {
        let mut units = Vec::new();
        for index in 0..=MAX_NAME_UNITS {
            let offset = address
                .checked_add(2 * index as u64)
                .ok_or(MemoryError::Overflow)?;
            let unit = memory.read_u16(offset)?;
            if unit == 0 {
                return String::from_utf16(&units).map_err(|_| ERROR_INVALID_PARAMETER.into());
            }
            units.push(unit);
        }
    } else {
        let mut bytes = Vec::new();
        for index in 0..=MAX_NAME_UNITS {
            let offset = address
                .checked_add(index as u64)
                .ok_or(MemoryError::Overflow)?;
            let byte = memory.read_u8(offset)?;
            if byte == 0 {
                return String::from_utf8(bytes).map_err(|_| ERROR_INVALID_PARAMETER.into());
            }
            bytes.push(byte);
        }
    }
    Err(ERROR_INVALID_PARAMETER.into())
}

fn canonical_name(name: &str) -> String {
    name.chars()
        .map(|character| {
            let mut upper = character.to_uppercase();
            let first = upper.next().unwrap_or(character);
            // Keep an expanding lowercase spelling distinct from a name
            // that actually contains the corresponding sequence of letters.
            if upper.next().is_none() {
                first
            } else {
                character
            }
        })
        .collect()
}

fn relative_path(parent: &str, child: &str) -> RegistryResult<String> {
    if child.is_empty() {
        return Ok(parent.to_owned());
    }
    let child = canonical_name(child);
    let path = if parent.is_empty() {
        child
    } else {
        format!("{parent}\\{child}")
    };
    if path.encode_utf16().count() > MAX_NAME_UNITS
        || path.split('\\').count() > MAX_KEY_DEPTH
        || path
            .split('\\')
            .any(|part| part.is_empty() || part.encode_utf16().count() > 255)
    {
        return Err(ERROR_INVALID_PARAMETER.into());
    }
    Ok(path)
}

fn direct_subkeys_in<'a>(keys: &'a KeyTree, path: &str) -> Vec<&'a str> {
    let prefix = if path.is_empty() {
        String::new()
    } else {
        format!("{path}\\")
    };
    keys.keys()
        .filter_map(|candidate| {
            let rest = if prefix.is_empty() {
                Some(candidate.as_str())
            } else {
                candidate.strip_prefix(&prefix)
            }?;
            if rest.is_empty() || rest.contains('\\') {
                None
            } else {
                Some(rest)
            }
        })
        .collect()
}

/// Convert stored UTF-16, terminator included, to the narrow spelling the
/// guest's synthetic encoding uses.
fn units_to_narrow(units: &[u16]) -> RegistryResult<Vec<u8>> {
    let body = match units.split_last() {
        Some((0, body)) => body,
        _ => return Err(ERROR_INVALID_PARAMETER.into()),
    };
    let text = String::from_utf16(body).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let mut bytes = text.into_bytes();
    bytes.push(0);
    Ok(bytes)
}

fn multi_units_to_narrow(units: &[u16]) -> RegistryResult<Vec<u8>> {
    if units.len() < 2 || units[units.len() - 1] != 0 || units[units.len() - 2] != 0 {
        return Err(ERROR_INVALID_PARAMETER.into());
    }
    let body = &units[..units.len() - 2];
    let mut bytes = Vec::new();
    if !body.is_empty() {
        for piece in body.split(|&unit| unit == 0) {
            let text = String::from_utf16(piece).map_err(|_| ERROR_INVALID_PARAMETER)?;
            bytes.extend(text.into_bytes());
            bytes.push(0);
        }
    }
    bytes.push(0);
    Ok(bytes)
}

/// Validate a wide string value exactly as winreg.h documents: strings carry
/// one terminating null, and a multi-string carries a final empty string.
fn normalize_wide_string(bytes: &[u8], multi: bool) -> RegistryResult<Vec<u8>> {
    let units = decode_units(bytes)?;
    if multi {
        if units.len() < 2 || units[units.len() - 1] != 0 || units[units.len() - 2] != 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        let body = &units[..units.len() - 2];
        if !body.is_empty() {
            for piece in body.split(|&unit| unit == 0) {
                if piece.is_empty() {
                    return Err(ERROR_INVALID_PARAMETER.into());
                }
                String::from_utf16(piece).map_err(|_| ERROR_INVALID_PARAMETER)?;
            }
        }
    } else {
        if units.is_empty() || units[units.len() - 1] != 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        if units[..units.len() - 1].contains(&0) {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        String::from_utf16(&units[..units.len() - 1]).map_err(|_| ERROR_INVALID_PARAMETER)?;
    }
    Ok(bytes.to_vec())
}

/// Widen a narrow string value through the guest's synthetic UTF-8 encoding
/// and store it in the UTF-16 form every read uses.
fn widen_narrow_string(bytes: &[u8], multi: bool) -> RegistryResult<Vec<u8>> {
    if multi {
        if bytes.len() < 2 || bytes[bytes.len() - 1] != 0 || bytes[bytes.len() - 2] != 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        let body = &bytes[..bytes.len() - 2];
        let mut units: Vec<u16> = Vec::new();
        if !body.is_empty() {
            for piece in body.split(|&byte| byte == 0) {
                if piece.is_empty() {
                    return Err(ERROR_INVALID_PARAMETER.into());
                }
                let text = std::str::from_utf8(piece).map_err(|_| ERROR_INVALID_PARAMETER)?;
                units.extend(text.encode_utf16());
                units.push(0);
            }
        }
        units.push(0);
        Ok(units_bytes(&units))
    } else {
        if bytes.is_empty() || bytes[bytes.len() - 1] != 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        if bytes[..bytes.len() - 1].contains(&0) {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        let text =
            std::str::from_utf8(&bytes[..bytes.len() - 1]).map_err(|_| ERROR_INVALID_PARAMETER)?;
        Ok(string_bytes(text))
    }
}

/// The bytes a query of the requested width returns for a stored value.
/// Narrow strings are re-encoded, so their size can differ from the wide one.
fn value_bytes(value: &Value, wide: bool) -> RegistryResult<Vec<u8>> {
    match value.kind {
        REG_SZ | REG_EXPAND_SZ => {
            if wide {
                Ok(value.data.clone())
            } else {
                units_to_narrow(&decode_units(&value.data)?)
            }
        }
        REG_MULTI_SZ => {
            if wide {
                Ok(value.data.clone())
            } else {
                multi_units_to_narrow(&decode_units(&value.data)?)
            }
        }
        _ => Ok(value.data.clone()),
    }
}

fn expand_value(
    value: &Value,
    wide: bool,
    resolve: impl FnMut(&[u16]) -> Option<String>,
) -> RegistryResult<Vec<u8>> {
    let units = decode_units(&value.data)?;
    let body = match units.split_last() {
        Some((0, body)) => body,
        _ => return Err(ERROR_INVALID_PARAMETER.into()),
    };
    // Expansion is always resolved in Unicode, then narrowed if the caller
    // asked for the ANSI form.
    let mut expanded = environment::expand_units(body, true, resolve);
    expanded.push(0);
    if wide {
        Ok(units_bytes(&expanded))
    } else {
        units_to_narrow(&expanded)
    }
}

fn type_bit(kind: u32) -> u32 {
    match kind {
        REG_NONE => RRF_RT_REG_NONE,
        REG_SZ => RRF_RT_REG_SZ,
        REG_EXPAND_SZ => RRF_RT_REG_EXPAND_SZ,
        REG_BINARY => RRF_RT_REG_BINARY,
        REG_DWORD => RRF_RT_REG_DWORD,
        REG_MULTI_SZ => RRF_RT_REG_MULTI_SZ,
        REG_QWORD => RRF_RT_REG_QWORD,
        _ => 0,
    }
}

/// Read and normalize the data of one SetValue call. The size checks follow
/// the documented per-type widths, and a string must carry its terminator.
fn read_set_data(
    memory: &GuestMemory,
    kind: u32,
    data: u64,
    size: u32,
    wide: bool,
) -> RegistryResult<Vec<u8>> {
    if u64::from(size) > MAX_VALUE_BYTES {
        return Err(ERROR_NOT_ENOUGH_MEMORY.into());
    }
    let size = size as usize;
    match kind {
        REG_NONE | REG_BINARY => {
            if size == 0 {
                return Ok(Vec::new());
            }
            if data == 0 {
                return Err(ERROR_INVALID_PARAMETER.into());
            }
            let mut bytes = vec![0u8; size];
            memory.read_bytes(data, &mut bytes)?;
            Ok(bytes)
        }
        REG_DWORD => {
            if size != 4 || data == 0 {
                return Err(ERROR_INVALID_PARAMETER.into());
            }
            Ok(memory.read_u32(data)?.to_le_bytes().to_vec())
        }
        REG_QWORD => {
            if size != 8 || data == 0 {
                return Err(ERROR_INVALID_PARAMETER.into());
            }
            Ok(memory.read_u64(data)?.to_le_bytes().to_vec())
        }
        REG_SZ | REG_EXPAND_SZ | REG_MULTI_SZ => {
            if size == 0 || data == 0 {
                return Err(ERROR_INVALID_PARAMETER.into());
            }
            let mut bytes = vec![0u8; size];
            memory.read_bytes(data, &mut bytes)?;
            if wide {
                normalize_wide_string(&bytes, kind == REG_MULTI_SZ)
            } else {
                widen_narrow_string(&bytes, kind == REG_MULTI_SZ)
            }
        }
        _ => Err(ERROR_NOT_SUPPORTED.into()),
    }
}

struct OpenKey {
    hive: Hive,
    path: String,
    access: u32,
}

/// The local-machine hive is rebuilt when the reported processor count
/// changes, so its processor entries stay coherent with `GuestSystemProfile`.
struct MachineHive {
    processors: u32,
    keys: KeyTree,
}

impl MachineHive {
    fn new(processors: u32) -> Self {
        let mut keys = KeyTree::new();
        for path in [
            "",
            "SOFTWARE",
            "SOFTWARE\\MICROSOFT",
            "SOFTWARE\\MICROSOFT\\WINDOWS NT",
            "SOFTWARE\\MICROSOFT\\WINDOWS NT\\CURRENTVERSION",
            "HARDWARE",
            "HARDWARE\\DESCRIPTION",
            "HARDWARE\\DESCRIPTION\\SYSTEM",
            "HARDWARE\\DESCRIPTION\\SYSTEM\\CENTRALPROCESSOR",
        ] {
            keys.insert(path.to_owned(), BTreeMap::new());
        }
        let version = keys
            .get_mut("SOFTWARE\\MICROSOFT\\WINDOWS NT\\CURRENTVERSION")
            .expect("seeded version key");
        for (name, value) in [
            ("BUILDLAB", Value::sz("xenora")),
            ("CURRENTBUILD", Value::sz("19045")),
            ("CURRENTBUILDNUMBER", Value::sz("19045")),
            ("CURRENTMAJORVERSIONNUMBER", Value::dword(10)),
            ("CURRENTMINORVERSIONNUMBER", Value::dword(0)),
            ("EDITIONID", Value::sz("Xenora")),
            ("INSTALLATIONTYPE", Value::sz("Client")),
            ("PRODUCTNAME", Value::sz("Xenora Synthetic Windows")),
            ("REGISTEREDOWNER", Value::sz("Xenora Research")),
            ("SYSTEMROOT", Value::sz("C:\\Windows")),
            ("UBR", Value::dword(0)),
        ] {
            version.insert(name.to_owned(), value);
        }
        let system = keys
            .get_mut("HARDWARE\\DESCRIPTION\\SYSTEM")
            .expect("seeded system key");
        system.insert(
            "SYSTEMBIOSVERSION".to_owned(),
            Value::multi(&["XENORA", "1.0"]),
        );
        for processor in 0..processors {
            let path = format!("HARDWARE\\DESCRIPTION\\SYSTEM\\CENTRALPROCESSOR\\{processor}");
            let mut values = BTreeMap::new();
            for (name, value) in [
                ("IDENTIFIER", Value::sz("Xenora Synthetic x86-64")),
                (
                    "PROCESSORNAMESTRING",
                    Value::sz("Xenora Synthetic Processor"),
                ),
                ("UPDATE STATUS", Value::dword(0)),
                ("VENDORIDENTIFIER", Value::sz("Xenora")),
            ] {
                values.insert(name.to_owned(), value);
            }
            keys.insert(path, values);
        }
        Self { processors, keys }
    }
}

pub(crate) struct GuestRegistry {
    user_keys: KeyTree,
    security_descriptors: BTreeMap<String, xenora_security::SecurityDescriptor>,
    machine: Option<MachineHive>,
    handles: BTreeMap<u64, OpenKey>,
    next_handle: u32,
    value_count: usize,
}

impl Default for GuestRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl GuestRegistry {
    fn new() -> Self {
        Self {
            security_descriptors: BTreeMap::new(),
            user_keys: BTreeMap::from([(String::new(), BTreeMap::new())]),
            machine: None,
            handles: BTreeMap::new(),
            next_handle: 0,
            value_count: 0,
        }
    }

    fn key(&self, handle: u64) -> RegistryResult<(Hive, String, u32)> {
        if let Some(root) = predefined_root(handle) {
            let hive = hive_of(root);
            let access = match hive {
                Hive::CurrentUser => LEGACY_ACCESS,
                Hive::LocalMachine => MACHINE_ACCESS,
                Hive::Unsupported => 0,
            };
            return Ok((hive, String::new(), access));
        }
        let key = self.handles.get(&handle).ok_or(ERROR_INVALID_HANDLE)?;
        Ok((key.hive, key.path.clone(), key.access))
    }

    pub(crate) fn object_security(
        &mut self,
        handle: Option<u64>,
        name: Option<&str>,
        profile: &GuestSystemProfile,
        operation: impl FnOnce(
            &mut xenora_security::SecurityDescriptor,
        ) -> xenora_security::SecurityDescriptor,
        writing: bool,
    ) -> Result<xenora_security::SecurityDescriptor, u32> {
        use super::advapi::object_security::default_descriptor;
        let status = |error| match error {
            RegistryError::Status(value) => value,
            RegistryError::Memory(_) => ERROR_INVALID_PARAMETER,
        };
        let (hive, path) = if let Some(handle) = handle {
            let (hive, path, _) = self.key(handle).map_err(status)?;
            (hive, path)
        } else if let Some(name) = name {
            let (root, path) = name.split_once('\\').unwrap_or((name, ""));
            let hive = match root.to_ascii_uppercase().as_str() {
                "CURRENT_USER" | "HKEY_CURRENT_USER" | "HKCU" => Hive::CurrentUser,
                "MACHINE" | "HKEY_LOCAL_MACHINE" | "HKLM" => Hive::LocalMachine,
                _ => return Err(ERROR_INVALID_PARAMETER),
            };
            (hive, relative_path("", path).map_err(status)?)
        } else {
            return Err(ERROR_INVALID_PARAMETER);
        };
        if writing && hive != Hive::CurrentUser {
            return Err(ERROR_ACCESS_DENIED);
        }
        if !self
            .keys_for(hive, profile)
            .map_err(status)?
            .contains_key(&path)
        {
            return Err(ERROR_FILE_NOT_FOUND);
        }
        if hive == Hive::CurrentUser && writing {
            return Ok(operation(
                self.security_descriptors
                    .entry(path)
                    .or_insert_with(default_descriptor),
            ));
        }
        let mut descriptor = if hive == Hive::CurrentUser {
            self.security_descriptors
                .get(&path)
                .cloned()
                .unwrap_or_else(default_descriptor)
        } else {
            default_descriptor()
        };
        Ok(operation(&mut descriptor))
    }

    fn available_handle(&self) -> RegistryResult<u64> {
        if self.handles.len() >= MAX_HANDLES {
            return Err(ERROR_NOT_ENOUGH_MEMORY.into());
        }
        let next = self
            .next_handle
            .checked_add(1)
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        Ok(HANDLE_BASE + u64::from(next))
    }

    fn insert_handle(&mut self, handle: u64, hive: Hive, path: String, access: u32) {
        self.handles.insert(handle, OpenKey { hive, path, access });
        self.next_handle = (handle - HANDLE_BASE) as u32;
    }

    fn machine(&mut self, profile: &GuestSystemProfile) -> &KeyTree {
        let processors = profile.processors.clamp(1, MAX_PROCESSORS);
        let rebuild = match &self.machine {
            Some(machine) => machine.processors != processors,
            None => true,
        };
        if rebuild {
            self.machine = Some(MachineHive::new(processors));
        }
        &self.machine.as_ref().expect("machine hive").keys
    }

    fn keys_for(&mut self, hive: Hive, profile: &GuestSystemProfile) -> RegistryResult<&KeyTree> {
        match hive {
            Hive::CurrentUser => Ok(&self.user_keys),
            Hive::LocalMachine => Ok(self.machine(profile)),
            Hive::Unsupported => Err(ERROR_FILE_NOT_FOUND.into()),
        }
    }

    fn value(
        &mut self,
        hive: Hive,
        path: &str,
        name: &str,
        profile: &GuestSystemProfile,
    ) -> RegistryResult<Value> {
        let keys = self.keys_for(hive, profile)?;
        let values = keys.get(path).ok_or(ERROR_FILE_NOT_FOUND)?;
        values
            .get(name)
            .cloned()
            .ok_or_else(|| ERROR_FILE_NOT_FOUND.into())
    }

    fn store_value(
        &mut self,
        path: &str,
        name: &str,
        kind: u32,
        data: Vec<u8>,
    ) -> RegistryResult<()> {
        let values = self.user_keys.get_mut(path).ok_or(ERROR_FILE_NOT_FOUND)?;
        if !values.contains_key(name) {
            if self.value_count >= MAX_VALUES {
                return Err(ERROR_NOT_ENOUGH_MEMORY.into());
            }
            self.value_count += 1;
        }
        values.insert(name.to_owned(), Value { kind, data });
        Ok(())
    }

    fn remove_subtree(&mut self, path: &str, include_self: bool) -> usize {
        let prefix = format!("{path}\\");
        let doomed: Vec<String> = self
            .user_keys
            .keys()
            .filter(|candidate| candidate.starts_with(&prefix))
            .cloned()
            .collect();
        let mut removed = 0;
        // Every form clears the target key's own values; only the key node
        // itself depends on `include_self`.
        if let Some(values) = self.user_keys.get_mut(path) {
            removed += values.len();
            values.clear();
        }
        for key in doomed {
            self.security_descriptors.remove(&key);
            if let Some(values) = self.user_keys.remove(&key) {
                removed += values.len();
            }
        }
        if include_self {
            self.user_keys.remove(path);
            self.security_descriptors.remove(path);
        }
        removed
    }

    #[allow(clippy::too_many_arguments)]
    fn open(
        &mut self,
        memory: &mut GuestMemory,
        profile: &GuestSystemProfile,
        key: u64,
        subkey_ptr: u64,
        reserved: u64,
        sam: u64,
        output: u64,
        legacy: bool,
        wide: bool,
    ) -> RegistryResult<()> {
        let access = if legacy {
            LEGACY_ACCESS
        } else {
            if reserved as u32 != 0 {
                return Err(ERROR_INVALID_PARAMETER.into());
            }
            requested_access(sam as u32)?
        };
        if output == 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        let (hive, parent, _) = self.key(key)?;
        let subkey = read_name(memory, subkey_ptr, wide)?;
        if subkey.is_empty() && (legacy || predefined_root(key).is_some()) {
            memory.write_u64(output, key)?;
            return Ok(());
        }
        let path = relative_path(&parent, &subkey)?;
        if !self.keys_for(hive, profile)?.contains_key(&path) {
            return Err(ERROR_FILE_NOT_FOUND.into());
        }
        let handle = self.available_handle()?;
        memory.write_u64(output, handle)?;
        self.insert_handle(handle, hive, path, access);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn create(
        &mut self,
        memory: &mut GuestMemory,
        key: u64,
        subkey_ptr: u64,
        reserved: u64,
        options: u64,
        access_mask: u64,
        security: u64,
        output: u64,
        disposition: u64,
        wide: bool,
    ) -> RegistryResult<()> {
        let (hive, parent, parent_access) = self.key(key)?;
        let options = options as u32;
        let access = requested_access(access_mask as u32)?;
        if subkey_ptr == 0 || reserved as u32 != 0 || output == 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        if hive != Hive::CurrentUser {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        // Both ordinary and volatile keys have the same guest-run lifetime.
        if options > 1 || security != 0 {
            return Err(ERROR_NOT_SUPPORTED.into());
        }
        let path = relative_path(&parent, &read_name(memory, subkey_ptr, wide)?)?;
        let mut missing = Vec::new();
        if !self.user_keys.contains_key(&path) {
            for (offset, _) in path.match_indices('\\') {
                let prefix = &path[..offset];
                if !self.user_keys.contains_key(prefix) {
                    missing.push(prefix);
                }
            }
            missing.push(path.as_str());
        }
        // Only creating a missing key needs KEY_CREATE_SUB_KEY; opening an
        // existing key, including the handle's own key through an empty
        // subkey, does not.
        if !missing.is_empty() && parent_access & KEY_CREATE_SUB_KEY == 0 {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        if self.user_keys.len() + missing.len() > MAX_KEYS {
            return Err(ERROR_NOT_ENOUGH_MEMORY.into());
        }

        let handle = self.available_handle()?;
        memory.check_write(output, 8)?;
        if disposition != 0 {
            memory.write_u32(
                disposition,
                if missing.is_empty() {
                    REG_OPENED_EXISTING_KEY
                } else {
                    REG_CREATED_NEW_KEY
                },
            )?;
        }
        memory.write_u64(output, handle)?;
        for key in missing {
            self.user_keys.insert(key.to_owned(), BTreeMap::new());
        }
        self.insert_handle(handle, Hive::CurrentUser, path, access);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn set(
        &mut self,
        memory: &GuestMemory,
        key: u64,
        name_ptr: u64,
        reserved: u64,
        value_type: u64,
        data: u64,
        size: u64,
        wide: bool,
    ) -> RegistryResult<()> {
        let (hive, path, access) = self.key(key)?;
        if hive != Hive::CurrentUser || access & KEY_SET_VALUE == 0 {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        if reserved as u32 != 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        let kind = value_type as u32;
        let bytes = read_set_data(memory, kind, data, size as u32, wide)?;
        let name = canonical_name(&read_name(memory, name_ptr, wide)?);
        self.store_value(&path, &name, kind, bytes)
    }

    #[allow(clippy::too_many_arguments)]
    fn query(
        &mut self,
        memory: &mut GuestMemory,
        profile: &GuestSystemProfile,
        key: u64,
        name_ptr: u64,
        reserved: u64,
        type_out: u64,
        data: u64,
        size: u64,
        wide: bool,
    ) -> RegistryResult<()> {
        let (hive, path, access) = self.key(key)?;
        if access & KEY_QUERY_VALUE == 0 {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        let name = canonical_name(&read_name(memory, name_ptr, wide)?);
        if reserved != 0 || (data != 0 && size == 0) {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        let value = self.value(hive, &path, &name, profile)?;
        let bytes = value_bytes(&value, wide)?;
        let required = bytes.len() as u32;
        let capacity = if size != 0 {
            memory.check_write(size, 4)?;
            let capacity = memory.read_u32(size)?;
            memory.write_u32(size, required)?;
            capacity
        } else {
            0
        };
        if type_out != 0 {
            memory.write_u32(type_out, value.kind)?;
        }
        if data == 0 {
            return Ok(());
        }
        if capacity < required {
            return Err(ERROR_MORE_DATA.into());
        }
        memory.check_write(data, bytes.len())?;
        memory.write_bytes(data, &bytes)?;
        Ok(())
    }

    /// Enumerate one value by zero-based index in the model's deterministic
    /// name order. A short name buffer reports ERROR_MORE_DATA without
    /// changing `lpcchValueName`, as the documentation states.
    #[allow(clippy::too_many_arguments)]
    fn enum_value(
        &mut self,
        memory: &mut GuestMemory,
        profile: &GuestSystemProfile,
        key: u64,
        index: u32,
        name: u64,
        name_size: u64,
        reserved: u64,
        type_out: u64,
        data: u64,
        size: u64,
        wide: bool,
    ) -> RegistryResult<()> {
        let (hive, path, access) = self.key(key)?;
        if access & KEY_QUERY_VALUE == 0 {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        if reserved != 0 || name == 0 || name_size == 0 || (data != 0 && size == 0) {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        let (value_name, value) = {
            let keys = self.keys_for(hive, profile)?;
            let values = keys.get(&path).ok_or(ERROR_FILE_NOT_FOUND)?;
            match values.iter().nth(index as usize) {
                Some((name, value)) => (name.clone(), value.clone()),
                None => return Err(ERROR_NO_MORE_ITEMS.into()),
            }
        };
        let name_units = value_name.encode_utf16().count();
        let required_name = name_units as u32 + 1;
        let bytes = value_bytes(&value, wide)?;
        let required_data = bytes.len() as u32;
        let name_capacity = memory.read_u32(name_size)?;
        let data_capacity = if size != 0 { memory.read_u32(size)? } else { 0 };
        if name_capacity < required_name || (data != 0 && data_capacity < required_data) {
            if size != 0 {
                memory.check_write(size, 4)?;
                memory.write_u32(size, required_data)?;
            }
            if type_out != 0 {
                memory.write_u32(type_out, value.kind)?;
            }
            return Err(ERROR_MORE_DATA.into());
        }
        if wide {
            for (offset, unit) in value_name.encode_utf16().chain([0]).enumerate() {
                memory.write_u16(name + 2 * offset as u64, unit)?;
            }
        } else {
            // The narrow form uses the stored ASCII spelling; this host model
            // does not synthesize another ANSI code page.
            let bytes = value_name
                .bytes()
                .map(|byte| {
                    if byte.is_ascii() {
                        Ok(byte)
                    } else {
                        Err(ERROR_INVALID_PARAMETER)
                    }
                })
                .collect::<Result<Vec<u8>, u32>>()?;
            memory.write_bytes(name, &bytes)?;
            memory.write_u8(name + bytes.len() as u64, 0)?;
        }
        memory.write_u32(name_size, name_units as u32)?;
        if size != 0 {
            memory.write_u32(size, required_data)?;
        }
        if type_out != 0 {
            memory.write_u32(type_out, value.kind)?;
        }
        if data != 0 {
            memory.write_bytes(data, &bytes)?;
        }
        Ok(())
    }

    /// One direct subkey by zero-based index in the model's deterministic
    /// name order, with the documented name and class sizing.
    #[allow(clippy::too_many_arguments)]
    fn enum_key(
        &mut self,
        memory: &mut GuestMemory,
        profile: &GuestSystemProfile,
        key: u64,
        index: u32,
        name: u64,
        name_size: u64,
        reserved: u64,
        class: u64,
        class_size: u64,
        last_write: u64,
        wide: bool,
    ) -> RegistryResult<()> {
        let (hive, path, access) = self.key(key)?;
        if access & KEY_ENUMERATE_SUB_KEYS == 0 {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        if reserved != 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        if name == 0 || name_size == 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        let subkeys: Vec<String> = {
            let keys = self.keys_for(hive, profile)?;
            keys.get(&path).ok_or(ERROR_FILE_NOT_FOUND)?;
            direct_subkeys_in(keys, &path)
                .into_iter()
                .map(str::to_owned)
                .collect()
        };
        let Some(subkey) = subkeys.get(index as usize) else {
            return Err(ERROR_NO_MORE_ITEMS.into());
        };
        let required_units = subkey.encode_utf16().count() + 1;
        let capacity = memory.read_u32(name_size)? as usize;
        if capacity < required_units {
            memory.write_u32(name_size, required_units as u32)?;
            return Err(ERROR_MORE_DATA.into());
        }
        if wide {
            for (offset, unit) in subkey.encode_utf16().chain([0]).enumerate() {
                memory.write_u16(name + 2 * offset as u64, unit)?;
            }
        } else {
            // The narrow form uses the stored ASCII spelling; this host model
            // does not synthesize another ANSI code page.
            let bytes = subkey
                .bytes()
                .map(|byte| {
                    if byte.is_ascii() {
                        Ok(byte)
                    } else {
                        Err(ERROR_INVALID_PARAMETER)
                    }
                })
                .collect::<Result<Vec<u8>, u32>>()?;
            memory.write_bytes(name, &bytes)?;
            memory.write_u8(name + bytes.len() as u64, 0)?;
        }
        memory.write_u32(name_size, required_units.saturating_sub(1) as u32)?;

        // The synthetic hive stores no per-key class or last-write time.
        if class != 0 {
            if class_size == 0 {
                return Err(ERROR_INVALID_PARAMETER.into());
            }
            let class_capacity = memory.read_u32(class_size)?;
            if class_capacity < 1 {
                memory.write_u32(class_size, 1)?;
                return Err(ERROR_MORE_DATA.into());
            }
            if wide {
                memory.write_u16(class, 0)?;
            } else {
                memory.write_u8(class, 0)?;
            }
            memory.write_u32(class_size, 0)?;
        }
        if last_write != 0 {
            memory.check_write(last_write, 8)?;
            memory.write_u64(last_write, 0)?;
        }
        Ok(())
    }

    /// RegSetKeyValueW/A writes a value in an existing subkey.
    #[allow(clippy::too_many_arguments)]
    fn set_key_value(
        &mut self,
        memory: &GuestMemory,
        key: u64,
        subkey_ptr: u64,
        name_ptr: u64,
        value_type: u64,
        data: u64,
        size: u64,
        wide: bool,
    ) -> RegistryResult<()> {
        let (hive, parent, access) = self.key(key)?;
        if hive != Hive::CurrentUser || access & KEY_SET_VALUE == 0 {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        let subkey = read_name(memory, subkey_ptr, wide)?;
        let path = relative_path(&parent, &subkey)?;
        if !self.user_keys.contains_key(&path) {
            return Err(ERROR_FILE_NOT_FOUND.into());
        }
        let kind = value_type as u32;
        let bytes = read_set_data(memory, kind, data, size as u32, wide)?;
        let name = canonical_name(&read_name(memory, name_ptr, wide)?);
        self.store_value(&path, &name, kind, bytes)
    }

    /// Key information: direct-subkey and value counts, the longest subkey and
    /// value names in characters, the longest value data in bytes, and the
    /// empty class, zero security descriptor and epoch last-write time the
    /// synthetic hive models.
    #[allow(clippy::too_many_arguments)]
    fn query_info(
        &mut self,
        memory: &mut GuestMemory,
        profile: &GuestSystemProfile,
        key: u64,
        class: u64,
        class_size: u64,
        reserved: u64,
        subkeys_out: u64,
        max_subkey_out: u64,
        max_class_out: u64,
        values_out: u64,
        max_value_name_out: u64,
        max_value_len_out: u64,
        security_out: u64,
        last_write: u64,
        wide: bool,
    ) -> RegistryResult<()> {
        let (hive, path, access) = self.key(key)?;
        if access & KEY_QUERY_VALUE == 0 {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        if reserved != 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        let (subkeys, max_subkey, values, max_value_name, max_value_len) = {
            let keys = self.keys_for(hive, profile)?;
            let entries = keys.get(&path).ok_or(ERROR_FILE_NOT_FOUND)?;
            let subkeys: Vec<&str> = direct_subkeys_in(keys, &path);
            let max_subkey = subkeys
                .iter()
                .map(|name| name.encode_utf16().count())
                .max()
                .unwrap_or(0);
            let max_value_name = entries
                .keys()
                .map(|name| name.encode_utf16().count())
                .max()
                .unwrap_or(0);
            // The documented field is the longest stored data component in
            // bytes, so it reports the wide string lengths the hive stores.
            let max_value_len = entries
                .values()
                .map(|value| value.data.len())
                .max()
                .unwrap_or(0);
            (
                subkeys.len() as u32,
                max_subkey as u32,
                entries.len() as u32,
                max_value_name as u32,
                max_value_len as u32,
            )
        };
        if class != 0 {
            if class_size == 0 {
                return Err(ERROR_INVALID_PARAMETER.into());
            }
            let capacity = memory.read_u32(class_size)?;
            if capacity == 0 {
                return Err(ERROR_MORE_DATA.into());
            }
            // The synthetic hive stores no class string, only its terminator.
            if wide {
                memory.check_write(class, 2)?;
                memory.write_u16(class, 0)?;
            } else {
                memory.check_write(class, 1)?;
                memory.write_u8(class, 0)?;
            }
            memory.write_u32(class_size, 0)?;
        }
        for (address, value) in [
            (subkeys_out, subkeys),
            (max_subkey_out, max_subkey),
            (max_class_out, 0),
            (values_out, values),
            (max_value_name_out, max_value_name),
            (max_value_len_out, max_value_len),
            (security_out, 0),
        ] {
            if address != 0 {
                memory.check_write(address, 4)?;
                memory.write_u32(address, value)?;
            }
        }
        if last_write != 0 {
            memory.check_write(last_write, 8)?;
            memory.write_u64(last_write, 0)?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn get_value(
        &mut self,
        memory: &mut GuestMemory,
        state: &ServicesState,
        key: u64,
        subkey_ptr: u64,
        value_ptr: u64,
        flags: u32,
        type_out: u64,
        data: u64,
        size: u64,
        wide: bool,
    ) -> RegistryResult<()> {
        if size == 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        // RRF_ZEROONFAILURE applies to every failure once the caller has
        // supplied a size and a data buffer, not only to a short buffer.
        let capacity = if data != 0 { memory.read_u32(size)? } else { 0 };
        let zero_on_failure = flags & RRF_ZEROONFAILURE != 0;
        if flags & !RRF_KNOWN != 0 {
            return fail_get_value(
                memory,
                data,
                capacity,
                zero_on_failure,
                ERROR_INVALID_PARAMETER,
            );
        }
        if flags & (RRF_SUBKEY_WOW6464KEY | RRF_SUBKEY_WOW6432KEY)
            == (RRF_SUBKEY_WOW6464KEY | RRF_SUBKEY_WOW6432KEY)
        {
            return fail_get_value(
                memory,
                data,
                capacity,
                zero_on_failure,
                ERROR_INVALID_PARAMETER,
            );
        }
        let explicit = flags & RRF_RT_ANY;
        if explicit != 0
            && explicit != RRF_RT_ANY
            && explicit & RRF_RT_REG_EXPAND_SZ != 0
            && flags & RRF_NOEXPAND == 0
            && explicit & RRF_RT_REG_SZ == 0
        {
            // winreg.h requires RRF_NOEXPAND for an explicit EXPAND_SZ filter.
            // Combining it with RRF_RT_REG_SZ uses the documented SZ coercion.
            return fail_get_value(
                memory,
                data,
                capacity,
                zero_on_failure,
                ERROR_INVALID_PARAMETER,
            );
        }
        let (hive, base, access) = match self.key(key) {
            Ok(key) => key,
            Err(RegistryError::Status(status)) => {
                return fail_get_value(memory, data, capacity, zero_on_failure, status);
            }
            Err(error) => return Err(error),
        };
        if access & KEY_QUERY_VALUE == 0 {
            return fail_get_value(memory, data, capacity, zero_on_failure, ERROR_ACCESS_DENIED);
        }
        let subkey = match read_name(memory, subkey_ptr, wide) {
            Ok(name) => name,
            Err(RegistryError::Status(status)) => {
                return fail_get_value(memory, data, capacity, zero_on_failure, status);
            }
            Err(error) => return Err(error),
        };
        let path = match relative_path(&base, &subkey) {
            Ok(path) => path,
            Err(RegistryError::Status(status)) => {
                return fail_get_value(memory, data, capacity, zero_on_failure, status);
            }
            Err(error) => return Err(error),
        };
        let value_name = match read_name(memory, value_ptr, wide) {
            Ok(name) => canonical_name(&name),
            Err(RegistryError::Status(status)) => {
                return fail_get_value(memory, data, capacity, zero_on_failure, status);
            }
            Err(error) => return Err(error),
        };
        let value = match self.value(hive, &path, &value_name, &state.guest_profile) {
            Ok(value) => value,
            Err(RegistryError::Status(status)) => {
                return fail_get_value(memory, data, capacity, zero_on_failure, status);
            }
            Err(error) => return Err(error),
        };
        let restriction = match flags & RRF_RT_ANY {
            0 | RRF_RT_ANY => RRF_RT_ANY,
            restriction => restriction,
        };
        // An expanded REG_EXPAND_SZ is reported as REG_SZ even when the
        // filter is RRF_RT_ANY; RRF_NOEXPAND keeps the stored type.
        let expanded = value.kind == REG_EXPAND_SZ && flags & RRF_NOEXPAND == 0;
        let reported = if expanded { REG_SZ } else { value.kind };
        let bytes = if expanded {
            expand_value(&value, wide, |units| {
                String::from_utf16(units)
                    .ok()
                    .filter(|name| !name.is_empty())
                    .and_then(|name| state.environment_variable_value(&name))
            })?
        } else {
            value_bytes(&value, wide)?
        };
        let required = bytes.len() as u32;
        let bit = type_bit(reported);
        if bit == 0 || restriction & bit == 0 {
            if zero_on_failure {
                zero_failed_buffer(memory, data, capacity)?;
            }
            memory.check_write(size, 4)?;
            memory.write_u32(size, required)?;
            if type_out != 0 {
                memory.write_u32(type_out, reported)?;
            }
            return Err(ERROR_UNSUPPORTED_TYPE.into());
        }
        if data == 0 {
            memory.check_write(size, 4)?;
            memory.write_u32(size, required)?;
            if type_out != 0 {
                memory.write_u32(type_out, reported)?;
            }
            return Ok(());
        }
        if capacity < required {
            if zero_on_failure {
                zero_failed_buffer(memory, data, capacity)?;
            }
            memory.check_write(size, 4)?;
            memory.write_u32(size, required)?;
            if type_out != 0 {
                memory.write_u32(type_out, reported)?;
            }
            return Err(ERROR_MORE_DATA.into());
        }
        memory.check_write(size, 4)?;
        memory.write_u32(size, required)?;
        if type_out != 0 {
            memory.write_u32(type_out, reported)?;
        }
        memory.check_write(data, bytes.len())?;
        memory.write_bytes(data, &bytes)?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn delete_value(
        &mut self,
        memory: &GuestMemory,
        key: u64,
        name_ptr: u64,
        wide: bool,
    ) -> RegistryResult<()> {
        let (hive, path, access) = self.key(key)?;
        if hive != Hive::CurrentUser || access & KEY_SET_VALUE == 0 {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        let name = canonical_name(&read_name(memory, name_ptr, wide)?);
        let removed = self
            .user_keys
            .get_mut(&path)
            .ok_or(ERROR_FILE_NOT_FOUND)?
            .remove(&name)
            .is_some();
        if !removed {
            return Err(ERROR_FILE_NOT_FOUND.into());
        }
        self.value_count = self.value_count.saturating_sub(1);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn delete_key(
        &mut self,
        memory: &GuestMemory,
        key: u64,
        subkey_ptr: u64,
        sam: u32,
        reserved: u32,
        wide: bool,
    ) -> RegistryResult<()> {
        let (hive, parent, _) = self.key(key)?;
        // The documentation states that the parent handle's access rights do
        // not affect the delete operation; the subkey is opened with DELETE.
        if hive != Hive::CurrentUser {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        if sam & WOW64_VIEWS == WOW64_VIEWS {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        if reserved != 0 || subkey_ptr == 0 {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        let subkey = read_name(memory, subkey_ptr, wide)?;
        if subkey.is_empty() {
            return Err(ERROR_INVALID_PARAMETER.into());
        }
        let path = relative_path(&parent, &subkey)?;
        if !self.user_keys.contains_key(&path) {
            return Err(ERROR_FILE_NOT_FOUND.into());
        }
        if !direct_subkeys_in(&self.user_keys, &path).is_empty() {
            // The documented contract requires a key without subkeys.
            return Err(ERROR_ACCESS_DENIED.into());
        }
        self.security_descriptors.remove(&path);
        let values = self.user_keys.remove(&path).expect("checked key");
        self.value_count = self.value_count.saturating_sub(values.len());
        Ok(())
    }

    fn delete_tree(
        &mut self,
        memory: &GuestMemory,
        key: u64,
        subkey_ptr: u64,
        wide: bool,
    ) -> RegistryResult<()> {
        let (hive, parent, access) = self.key(key)?;
        if hive != Hive::CurrentUser {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        let subkey = read_name(memory, subkey_ptr, wide)?;
        let (path, include_self) = if subkey.is_empty() {
            // A null or empty subkey clears the key's values and subkeys but
            // keeps the key itself.
            (parent, false)
        } else {
            (relative_path(&parent, &subkey)?, true)
        };
        let required = DELETE | KEY_ENUMERATE_SUB_KEYS | KEY_QUERY_VALUE;
        if access & required != required {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        if !self.user_keys.contains_key(&path) {
            return Err(ERROR_FILE_NOT_FOUND.into());
        }
        // The documented note covers the key named by the handle; values that
        // exist only below it do not add a KEY_SET_VALUE requirement here.
        let has_values = self
            .user_keys
            .get(&path)
            .is_some_and(|values| !values.is_empty());
        if has_values && access & KEY_SET_VALUE == 0 {
            return Err(ERROR_ACCESS_DENIED.into());
        }
        let removed = self.remove_subtree(&path, include_self);
        self.value_count = self.value_count.saturating_sub(removed);
        Ok(())
    }

    fn flush(&self, handle: u64) -> u32 {
        if predefined_root(handle).is_some() || self.handles.contains_key(&handle) {
            0
        } else {
            ERROR_INVALID_HANDLE
        }
    }

    fn close(&mut self, handle: u64) -> u32 {
        if predefined_root(handle).is_some() || self.handles.remove(&handle).is_some() {
            0
        } else {
            ERROR_INVALID_HANDLE
        }
    }
}

/// Zero the caller's failed buffer without allocating a host buffer whose
/// size the guest controls. At most the first mebibyte is cleared, the range
/// is validated before any byte is written, and clearing uses a small chunk.
fn zero_failed_buffer(memory: &mut GuestMemory, data: u64, capacity: u32) -> RegistryResult<()> {
    const CHUNK: usize = 4096;
    const MAX_ZERO: u32 = 1 << 20;
    let cleared = capacity.min(MAX_ZERO);
    if data == 0 || cleared == 0 {
        return Ok(());
    }
    memory.check_write(data, cleared as usize)?;
    let zeros = [0u8; CHUNK];
    let mut offset = 0u64;
    while offset < u64::from(cleared) {
        let length = (u64::from(cleared) - offset).min(CHUNK as u64) as usize;
        memory.write_bytes(data + offset, &zeros[..length])?;
        offset += length as u64;
    }
    Ok(())
}

fn fail_get_value(
    memory: &mut GuestMemory,
    data: u64,
    capacity: u32,
    zero_on_failure: bool,
    status: u32,
) -> RegistryResult<()> {
    if zero_on_failure {
        zero_failed_buffer(memory, data, capacity)?;
    }
    Err(status.into())
}

fn status(state: &ServicesState, teb: u64, result: RegistryResult<()>) -> Result<u64, ExitReason> {
    match result {
        Ok(()) => Ok(0),
        Err(RegistryError::Status(error)) => state.fail(teb, error, u64::from(error)),
        Err(RegistryError::Memory(error)) => Err(ExitReason::MemoryFault(error)),
    }
}

/// Open a registry key. The legacy forms have a three-argument ABI and use
/// their third argument for the output handle. The Ex forms use the fifth
/// argument and validate the access mask and reserved argument.
#[allow(clippy::too_many_arguments)]
pub(super) fn reg_open_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    subkey: u64,
    reserved: u64,
    sam: u64,
    output: u64,
    legacy: bool,
    wide: bool,
) -> Result<u64, ExitReason> {
    let profile = state.guest_profile.clone();
    let result = state.guest_registry().lock().expect("guest registry").open(
        memory, &profile, key, subkey, reserved, sam, output, legacy, wide,
    );
    status(state, teb, result)
}

/// RegCreateKeyExW/A creates the missing keys of the path inside the
/// current-user hive and answers whether the key was new.
#[allow(clippy::too_many_arguments)]
pub(super) fn reg_create_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    subkey: u64,
    reserved: u64,
    options: u64,
    access: u64,
    security: u64,
    output: u64,
    disposition: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let result = state
        .guest_registry()
        .lock()
        .expect("guest registry")
        .create(
            memory,
            key,
            subkey,
            reserved,
            options,
            access,
            security,
            output,
            disposition,
            wide,
        );
    status(state, teb, result)
}

/// RegSetValueExW/A stores one value of the documented type under the
/// canonicalized name.
#[allow(clippy::too_many_arguments)] // Preserves the Win32 arguments and guest context.
pub(super) fn reg_set_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    name: u64,
    reserved: u64,
    value_type: u64,
    data: u64,
    size: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let memory_read: &GuestMemory = memory;
    let result = state.guest_registry().lock().expect("guest registry").set(
        memory_read,
        key,
        name,
        reserved,
        value_type,
        data,
        size,
        wide,
    );
    status(state, teb, result)
}

/// RegSetKeyValueW/A writes a value in an existing subkey of the handle.
#[allow(clippy::too_many_arguments)]
pub(super) fn reg_set_key_value_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    subkey: u64,
    name: u64,
    value_type: u64,
    data: u64,
    size: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let memory_read: &GuestMemory = memory;
    let result = state
        .guest_registry()
        .lock()
        .expect("guest registry")
        .set_key_value(memory_read, key, subkey, name, value_type, data, size, wide);
    status(state, teb, result)
}

/// The query of a registry value: type, size and data beside the
/// documented short-buffer answer.
#[allow(clippy::too_many_arguments)]
pub(super) fn reg_query_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    name: u64,
    reserved: u64,
    type_out: u64,
    data: u64,
    size: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let profile = state.guest_profile.clone();
    let result = state
        .guest_registry()
        .lock()
        .expect("guest registry")
        .query(
            memory, &profile, key, name, reserved, type_out, data, size, wide,
        );
    status(state, teb, result)
}

/// RegEnumKeyExW/A copies one direct subkey name, class and last-write time.
#[allow(clippy::too_many_arguments)]
pub(super) fn reg_enum_key_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    index: u32,
    name: u64,
    name_size: u64,
    reserved: u64,
    class: u64,
    class_size: u64,
    last_write: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let profile = state.guest_profile.clone();
    let result = state
        .guest_registry()
        .lock()
        .expect("guest registry")
        .enum_key(
            memory, &profile, key, index, name, name_size, reserved, class, class_size, last_write,
            wide,
        );
    status(state, teb, result)
}

/// RegEnumValueW/A copies one value name, type and data by index.
#[allow(clippy::too_many_arguments)]
pub(super) fn reg_enum_value_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    index: u32,
    name: u64,
    name_size: u64,
    reserved: u64,
    type_out: u64,
    data: u64,
    size: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let profile = state.guest_profile.clone();
    let result = state
        .guest_registry()
        .lock()
        .expect("guest registry")
        .enum_value(
            memory, &profile, key, index, name, name_size, reserved, type_out, data, size, wide,
        );
    status(state, teb, result)
}

/// RegQueryInfoKeyW/A answers the bounded key statistics.
#[allow(clippy::too_many_arguments)]
pub(super) fn reg_query_info_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    class: u64,
    class_size: u64,
    reserved: u64,
    subkeys: u64,
    max_subkey: u64,
    max_class: u64,
    values: u64,
    max_value_name: u64,
    max_value_len: u64,
    security: u64,
    last_write: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let profile = state.guest_profile.clone();
    let result = state
        .guest_registry()
        .lock()
        .expect("guest registry")
        .query_info(
            memory,
            &profile,
            key,
            class,
            class_size,
            reserved,
            subkeys,
            max_subkey,
            max_class,
            values,
            max_value_name,
            max_value_len,
            security,
            last_write,
            wide,
        );
    status(state, teb, result)
}

/// RegGetValueW/A applies the documented type filter, expands REG_EXPAND_SZ
/// unless RRF_NOEXPAND is set, and zeroes the caller's buffer on failure when
/// RRF_ZEROONFAILURE is requested.
#[allow(clippy::too_many_arguments)]
pub(super) fn reg_get_value_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    subkey: u64,
    value: u64,
    flags: u64,
    type_out: u64,
    data: u64,
    size: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let result = state
        .guest_registry()
        .lock()
        .expect("guest registry")
        .get_value(
            memory,
            state,
            key,
            subkey,
            value,
            flags as u32,
            type_out,
            data,
            size,
            wide,
        );
    status(state, teb, result)
}

/// RegDeleteValueW/A removes one value from an open key.
pub(super) fn reg_delete_value_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    name: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let memory_read: &GuestMemory = memory;
    let result = state
        .guest_registry()
        .lock()
        .expect("guest registry")
        .delete_value(memory_read, key, name, wide);
    status(state, teb, result)
}

/// RegDeleteKeyW/A and RegDeleteKeyExW/A remove one key that has no subkeys.
#[allow(clippy::too_many_arguments)]
pub(super) fn reg_delete_key_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    subkey: u64,
    sam: u32,
    reserved: u32,
    wide: bool,
) -> Result<u64, ExitReason> {
    let memory_read: &GuestMemory = memory;
    let result = state
        .guest_registry()
        .lock()
        .expect("guest registry")
        .delete_key(memory_read, key, subkey, sam, reserved, wide);
    status(state, teb, result)
}

/// RegDeleteTreeW/A removes a subkey and everything under it, or clears the
/// children of the handle's own key when the subkey argument is null.
pub(super) fn reg_delete_tree_typed(
    state: &ServicesState,
    teb: u64,
    memory: &mut GuestMemory,
    key: u64,
    subkey: u64,
    wide: bool,
) -> Result<u64, ExitReason> {
    let memory_read: &GuestMemory = memory;
    let result = state
        .guest_registry()
        .lock()
        .expect("guest registry")
        .delete_tree(memory_read, key, subkey, wide);
    status(state, teb, result)
}

/// RegFlushKey answers the error directly as its return value.
pub(super) fn reg_flush_typed(state: &ServicesState, key: u64) -> u64 {
    u64::from(
        state
            .guest_registry()
            .lock()
            .expect("guest registry")
            .flush(key),
    )
}

/// RegCloseKey releases the handle and answers the error directly as its
/// return value rather than through the last-error channel.
pub(super) fn reg_close_typed(state: &ServicesState, key: u64) -> u64 {
    u64::from(
        state
            .guest_registry()
            .lock()
            .expect("guest registry")
            .close(key),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn processor_keys(registry: &mut GuestRegistry, processors: u32) -> Vec<String> {
        let profile = GuestSystemProfile { processors };
        registry
            .machine(&profile)
            .keys()
            .filter(|key| key.starts_with("HARDWARE\\DESCRIPTION\\SYSTEM\\CENTRALPROCESSOR\\"))
            .cloned()
            .collect()
    }

    #[test]
    fn machine_hive_rebuilds_when_the_processor_count_changes() {
        let mut registry = GuestRegistry::new();
        assert_eq!(
            processor_keys(&mut registry, 1),
            ["HARDWARE\\DESCRIPTION\\SYSTEM\\CENTRALPROCESSOR\\0"]
        );
        assert_eq!(
            processor_keys(&mut registry, 3),
            [
                "HARDWARE\\DESCRIPTION\\SYSTEM\\CENTRALPROCESSOR\\0",
                "HARDWARE\\DESCRIPTION\\SYSTEM\\CENTRALPROCESSOR\\1",
                "HARDWARE\\DESCRIPTION\\SYSTEM\\CENTRALPROCESSOR\\2",
            ]
        );
        assert_eq!(
            processor_keys(&mut registry, 1),
            ["HARDWARE\\DESCRIPTION\\SYSTEM\\CENTRALPROCESSOR\\0"]
        );
    }
}

fn phoenix_lookup(
    r: &GuestRegistry,
    m: &GuestMemory,
    key: u64,
    sub: u64,
    name: u64,
) -> RegistryResult<u32> {
    let (hive, parent, access) = r.key(key)?;
    if access & KEY_QUERY_VALUE == 0 {
        return Err(ERROR_ACCESS_DENIED.into());
    }
    if !matches!(hive, Hive::CurrentUser) {
        return Err(ERROR_FILE_NOT_FOUND.into());
    }
    let path = relative_path(&parent, &read_name(m, sub, true)?)?;
    let name = canonical_name(&read_name(m, name, true)?);
    let value = r
        .user_keys
        .get(&path)
        .and_then(|v| v.get(&name))
        .ok_or(ERROR_FILE_NOT_FOUND)?;
    // The bounded Phoenix registry surface reads DWORD values only.
    if value.kind != REG_DWORD || value.data.len() != 4 {
        return Err(ERROR_UNSUPPORTED_TYPE.into());
    }
    Ok(u32::from_le_bytes(
        value.data[..4]
            .try_into()
            .map_err(|_| RegistryError::from(ERROR_FILE_NOT_FOUND))?,
    ))
}

// PHOENIX XXIV: documented RegGetValueW flags and lookup precedence.

fn phoenix_get_flags(flags: u32, data: u64, size: u64) -> RegistryResult<()> {
    // Separate registry views remain outside the isolated HKCU model.
    if flags & !(RRF_TYPE_MASK | RRF_NOEXPAND | RRF_ZEROONFAILURE) != 0 || (data != 0 && size == 0)
    {
        return Err(ERROR_INVALID_PARAMETER.into());
    }
    Ok(())
}

fn phoenix_get_dword(
    r: &GuestRegistry,
    m: &GuestMemory,
    key: u64,
    sub: u64,
    name: u64,
    flags: u32,
) -> RegistryResult<u32> {
    // A type restriction applies to a value that actually exists.
    let value = phoenix_lookup(r, m, key, sub, name)?;
    let mask = flags & RRF_TYPE_MASK;
    if mask != 0 && mask & RRF_RT_REG_DWORD == 0 {
        return Err(ERROR_UNSUPPORTED_TYPE.into());
    }
    Ok(value)
}

fn phoenix_get_zero_on_failure(
    m: &mut GuestMemory,
    flags: u32,
    data: u64,
    capacity: u32,
    result: &RegistryResult<()>,
) -> Result<(), ExitReason> {
    if matches!(result, Err(RegistryError::Status(_)))
        && flags & RRF_ZEROONFAILURE != 0
        && data != 0
        && capacity != 0
    {
        if capacity > 1_048_576 {
            return Err(ExitReason::IllegalInstruction(0xfe));
        }
        m.check_write(data, capacity as usize)
            .map_err(ExitReason::MemoryFault)?;
        m.write_bytes(data, &vec![0; capacity as usize])
            .map_err(ExitReason::MemoryFault)?;
    }
    Ok(())
}

pub(super) fn register_phoenix_registry(
    registry: &mut crate::imports::ImportRegistry,
    state: &std::sync::Arc<ServicesState>,
) {
    use crate::imports::ServiceStatus;
    const GET: &str = "api-ms-win-core-registry-l1-1-0.dll";
    const DEL: &str = "api-ms-win-core-registry-l2-1-0.dll";
    const MULTI: &str = "api-ms-win-core-registry-l1-1-2.dll";
    let st = std::sync::Arc::clone(state);
    registry.register_with_status(
        GET,
        "RegGetValueW",
        ServiceStatus::Partial,
        move |a, c, m| {
            let ty = a.get(4, m).map_err(ExitReason::MemoryFault)?;
            let data = a.get(5, m).map_err(ExitReason::MemoryFault)?;
            let size = a.get(6, m).map_err(ExitReason::MemoryFault)?;
            let flags = a.r9 as u32;
            let capacity = if data != 0 && size != 0 {
                m.read_u32(size).map_err(ExitReason::MemoryFault)?
            } else {
                0
            };
            let result = (|| -> RegistryResult<()> {
                phoenix_get_flags(flags, data, size)?;
                let value = phoenix_get_dword(
                    &st.guest_registry().lock().expect("guest registry"),
                    m,
                    a.rcx,
                    a.rdx,
                    a.r8,
                    flags,
                )?;
                if ty != 0 {
                    m.check_write(ty, 4)?;
                }
                if size != 0 {
                    m.check_write(size, 4)?;
                }
                if data != 0 && capacity >= 4 {
                    m.check_write(data, 4)?;
                }
                if ty != 0 {
                    m.write_u32(ty, REG_DWORD)?;
                }
                if size != 0 {
                    m.write_u32(size, 4)?;
                }
                if data != 0 {
                    if capacity < 4 {
                        return Err(ERROR_MORE_DATA.into());
                    }
                    m.write_u32(data, value)?;
                }
                Ok(())
            })();
            phoenix_get_zero_on_failure(m, flags, data, capacity, &result)?;
            status(&st, c.gs_base, result)
        },
    );
    let st = std::sync::Arc::clone(state);
    registry.register_with_status(
        DEL,
        "RegDeleteKeyW",
        ServiceStatus::Partial,
        move |a, c, m| {
            let mut r = st.guest_registry().lock().expect("guest registry");
            let result = (|| -> RegistryResult<()> {
                let (hive, parent, access) = r.key(a.rcx)?;
                if !matches!(hive, Hive::CurrentUser) || access & KEY_SET_VALUE == 0 {
                    return Err(ERROR_ACCESS_DENIED.into());
                }
                let sub = read_name(m, a.rdx, true)?;
                if sub.is_empty() {
                    return Err(ERROR_INVALID_PARAMETER.into());
                }
                let path = relative_path(&parent, &sub)?;
                let prefix = format!("{path}\\");
                if !r.user_keys.contains_key(&path) {
                    return Err(ERROR_FILE_NOT_FOUND.into());
                }
                // Deletion of keys that are still open, or that have children,
                // is outside this bounded model; do not invalidate live handles.
                if r.user_keys.keys().any(|p| p.starts_with(&prefix))
                    || r.handles.values().any(|h| h.path == path)
                {
                    return Err(ERROR_ACCESS_DENIED.into());
                }
                let removed = r.user_keys.remove(&path).expect("checked registry key");
                r.value_count -= removed.len();
                Ok(())
            })();
            status(&st, c.gs_base, result)
        },
    );
    let st = std::sync::Arc::clone(state);
    registry.register_with_status(
        MULTI,
        "RegQueryMultipleValuesW",
        ServiceStatus::Partial,
        move |a, c, m| {
            let size = a.get(4, m).map_err(ExitReason::MemoryFault)?;
            let result = (|| -> RegistryResult<()> {
                let count = a.r8 as u32 as usize;
                if size == 0 || count == 0 || count > MAX_VALUES || a.rdx == 0 {
                    return Err(ERROR_INVALID_PARAMETER.into());
                }
                let capacity = m.read_u32(size)?;
                m.check_write(size, 4)?;
                // VALENTW (x64): name 0, length 8, value pointer 16, type 24.
                m.validate_access(a.rdx, count * 32, "write")?;
                let r = st.guest_registry().lock().expect("guest registry");
                let mut values = Vec::with_capacity(count);
                for i in 0..count {
                    let e = a
                        .rdx
                        .checked_add(i as u64 * 32)
                        .ok_or(MemoryError::Overflow)?;
                    values.push(phoenix_lookup(&r, m, a.rcx, 0, m.read_u64(e)?)?);
                }
                let needed = (count * 4) as u32;
                if a.r9 == 0 || capacity < needed {
                    m.write_u32(size, needed)?;
                    return Err(ERROR_MORE_DATA.into());
                }
                m.check_write(a.r9, needed as usize)?;
                // Avoid publishing inconsistent results for overlapping buffers.
                let desc_end = a
                    .rdx
                    .checked_add(count as u64 * 32)
                    .ok_or(MemoryError::Overflow)?;
                let data_end =
                    a.r9.checked_add(u64::from(needed))
                        .ok_or(MemoryError::Overflow)?;
                let size_end = size.checked_add(4).ok_or(MemoryError::Overflow)?;
                if (a.rdx < data_end && a.r9 < desc_end)
                    || (size < desc_end && a.rdx < size_end)
                    || (size < data_end && a.r9 < size_end)
                {
                    return Err(ERROR_INVALID_PARAMETER.into());
                }
                for (i, value) in values.into_iter().enumerate() {
                    let e = a.rdx + i as u64 * 32;
                    let ptr = a.r9 + i as u64 * 4;
                    m.write_u32(ptr, value)?;
                    m.write_u32(e + 8, 4)?;
                    m.write_u64(e + 16, ptr)?;
                    m.write_u32(e + 24, REG_DWORD)?;
                }
                m.write_u32(size, needed)?;
                Ok(())
            })();
            status(&st, c.gs_base, result)
        },
    );
}

// PHOENIX 197: additional operations on the existing isolated guest registry.
pub(super) fn register_batch197(
    registry: &mut crate::imports::ImportRegistry,
    state: &std::sync::Arc<ServicesState>,
) {
    use crate::imports::ServiceStatus;
    let st = std::sync::Arc::clone(state);
    let module = "api-ms-win-core-registry-l1-1-0.dll";
    if registry.binding(module, "RegOpenCurrentUser").is_none() {
        registry.register_with_status(
            module,
            "RegOpenCurrentUser",
            ServiceStatus::Partial,
            move |a, c, m| {
                let result = (|| -> RegistryResult<()> {
                    if a.rdx == 0 {
                        return Err(ERROR_INVALID_PARAMETER.into());
                    }
                    let access = requested_access(a.rcx as u32)?;
                    let mut r = st.guest_registry().lock().expect("guest registry");
                    let h = r.available_handle()?;
                    m.write_u64(a.rdx, h)?;
                    r.insert_handle(h, Hive::CurrentUser, String::new(), access);
                    Ok(())
                })();
                status(&st, c.gs_base, result)
            },
        );
    }
    let st = std::sync::Arc::clone(state);
    if registry.binding(module, "RegEnumKeyExW").is_none() {
        registry.register_with_status(
            module,
            "RegEnumKeyExW",
            ServiceStatus::Partial,
            move |a, c, m| {
                let reserved = a.get(4, m).map_err(ExitReason::MemoryFault)?;
                let class = a.get(5, m).map_err(ExitReason::MemoryFault)?;
                let classlen = a.get(6, m).map_err(ExitReason::MemoryFault)?;
                let time = a.get(7, m).map_err(ExitReason::MemoryFault)?;
                let result = (|| -> RegistryResult<()> {
                    if reserved != 0 || a.r8 == 0 || a.r9 == 0 || (class != 0 && classlen == 0) {
                        return Err(ERROR_INVALID_PARAMETER.into());
                    }
                    let r = st.guest_registry().lock().expect("guest registry");
                    let (hive, parent, access) = r.key(a.rcx)?;
                    if !matches!(hive, Hive::CurrentUser) {
                        return Err(259u32.into());
                    }
                    if access & KEY_QUERY_VALUE == 0 {
                        return Err(ERROR_ACCESS_DENIED.into());
                    }
                    let prefix = if parent.is_empty() {
                        String::new()
                    } else {
                        format!("{parent}\\")
                    };
                    let child = r
                        .user_keys
                        .keys()
                        .filter_map(|k| k.strip_prefix(&prefix))
                        .filter(|s| !s.is_empty() && !s.contains('\\'))
                        .nth(a.rdx as u32 as usize)
                        .ok_or(259u32)?;
                    let v: Vec<u16> = child.encode_utf16().chain([0]).collect();
                    let cap = m.read_u32(a.r9)?;
                    if cap < v.len() as u32 {
                        return Err(ERROR_MORE_DATA.into());
                    }
                    if class != 0 && m.read_u32(classlen)? == 0 {
                        return Err(ERROR_MORE_DATA.into());
                    }
                    m.check_write(a.r8, v.len() * 2)?;
                    m.check_write(a.r9, 4)?;
                    if classlen != 0 {
                        m.check_write(classlen, 4)?;
                    }
                    if class != 0 {
                        m.check_write(class, 2)?;
                    }
                    if time != 0 {
                        m.check_write(time, 8)?;
                    }
                    let b: Vec<u8> = v.iter().copied().flat_map(u16::to_le_bytes).collect();
                    m.write_bytes(a.r8, &b)?;
                    m.write_u32(a.r9, v.len() as u32 - 1)?;
                    if class != 0 {
                        m.write_u16(class, 0)?;
                    }
                    if classlen != 0 {
                        m.write_u32(classlen, 0)?;
                    }
                    if time != 0 {
                        m.write_u64(time, 0)?;
                    }
                    Ok(())
                })();
                status(&st, c.gs_base, result)
            },
        );
    }
    let st = std::sync::Arc::clone(state);
    let module = "api-ms-win-core-registry-l1-1-1.dll";
    if registry.binding(module, "RegSetKeyValueW").is_none() {
        registry.register_with_status(
            module,
            "RegSetKeyValueW",
            ServiceStatus::Partial,
            move |a, c, m| {
                let data = a.get(4, m).map_err(ExitReason::MemoryFault)?;
                let size = a.get(5, m).map_err(ExitReason::MemoryFault)?;
                let result = (|| -> RegistryResult<()> {
                    if a.r9 as u32 != REG_DWORD {
                        return Err(ERROR_NOT_SUPPORTED.into());
                    }
                    if data == 0 || size as u32 != DWORD_BYTES {
                        return Err(ERROR_INVALID_PARAMETER.into());
                    }
                    let mut r = st.guest_registry().lock().expect("guest registry");
                    let (hive, parent, access) = r.key(a.rcx)?;
                    if !matches!(hive, Hive::CurrentUser) || access & KEY_SET_VALUE == 0 {
                        return Err(ERROR_ACCESS_DENIED.into());
                    }
                    let path = relative_path(&parent, &read_name(m, a.rdx, true)?)?;
                    let name = canonical_name(&read_name(m, a.r8, true)?);
                    let value = m
                        .read_u32(data)
                        .map_err(|e| RegistryError::from(ERROR_INVALID_PARAMETER))?;
                    let typed = Value {
                        kind: REG_DWORD,
                        data: value.to_le_bytes().to_vec(),
                    };
                    let mut missing = Vec::new();
                    let mut sofar = String::new();
                    for part in path.split('\\').filter(|s| !s.is_empty()) {
                        if !sofar.is_empty() {
                            sofar.push('\\');
                        }
                        sofar.push_str(part);
                        if !r.user_keys.contains_key(&sofar) {
                            missing.push(sofar.clone());
                        }
                    }
                    let new = !r
                        .user_keys
                        .get(&path)
                        .is_some_and(|v| v.contains_key(&name));
                    if r.user_keys.len() + missing.len() > MAX_KEYS
                        || (new && r.value_count >= MAX_VALUES)
                    {
                        return Err(ERROR_NOT_ENOUGH_MEMORY.into());
                    }
                    for key in missing {
                        r.user_keys.insert(key, BTreeMap::new());
                    }
                    r.user_keys
                        .get_mut(&path)
                        .expect("registry path")
                        .insert(name, typed);
                    if new {
                        r.value_count += 1;
                    }
                    Ok(())
                })();
                status(&st, c.gs_base, result)
            },
        );
    }
}

#[cfg(test)]
mod phoenix_xxiv_registry_tests {
    use super::*;
    use crate::memory::MemoryPermissions;

    #[test]
    fn missing_value_precedes_type_restriction() {
        let mut r = GuestRegistry::new();
        let m = GuestMemory::new();
        assert!(matches!(
            phoenix_get_dword(&r, &m, HKCU as u64, 0, 0, 2),
            Err(RegistryError::Status(ERROR_FILE_NOT_FOUND))
        ));
        r.user_keys.get_mut("").unwrap().insert(
            String::new(),
            Value {
                kind: REG_DWORD,
                data: 42u32.to_le_bytes().to_vec(),
            },
        );
        assert!(matches!(
            phoenix_get_dword(&r, &m, HKCU as u64, 0, 0, 2),
            Err(RegistryError::Status(ERROR_UNSUPPORTED_TYPE))
        ));
        assert!(matches!(
            phoenix_get_dword(&r, &m, HKCU as u64, 0, 0, 0x10),
            Ok(42)
        ));
        assert!(matches!(
            phoenix_get_dword(&r, &m, HKCU as u64, 0, 0, 0x18),
            Ok(42)
        ));
        assert!(matches!(
            phoenix_get_dword(&r, &m, HKCU as u64, 0, 0, 0xffff),
            Ok(42)
        ));
    }

    #[test]
    fn documented_flags_and_zero_on_failure() {
        assert!(phoenix_get_flags(0x2000_0002, 1, 2).is_ok());
        assert!(phoenix_get_flags(0x3000_0010, 1, 2).is_ok());
        assert!(matches!(
            phoenix_get_flags(0x8000_0010, 1, 2),
            Err(RegistryError::Status(ERROR_INVALID_PARAMETER))
        ));
        assert!(phoenix_get_flags(0, 1, 0).is_err());
        let mut m = GuestMemory::new();
        m.map_region(0x10000, 4096, MemoryPermissions::READ_WRITE)
            .unwrap();
        m.write_u64(0x10000, u64::MAX).unwrap();
        let error = Err(RegistryError::Status(ERROR_MORE_DATA));
        phoenix_get_zero_on_failure(&mut m, 0x8000_0000, 0x10000, 4, &error).unwrap();
        assert_eq!(m.read_u64(0x10000), Ok(u64::MAX));
        phoenix_get_zero_on_failure(&mut m, RRF_ZEROONFAILURE, 0x10000, 4, &error).unwrap();
        assert_eq!(m.read_u64(0x10000), Ok(0xffff_ffff_0000_0000));
        m.write_u64(0x10000, u64::MAX).unwrap();
        phoenix_get_zero_on_failure(&mut m, RRF_ZEROONFAILURE, 0x10000, 4, &Ok(())).unwrap();
        assert_eq!(m.read_u64(0x10000), Ok(u64::MAX));
    }
}

const DWORD_BYTES: u32 = 4;
